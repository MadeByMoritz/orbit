// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The Secret Service of the session. Each program sees its own items and
//! can use them once it is open, by its own permission or by a dialog. The
//! service never has the master password; the dialog runs in a process of its
//! own and hands over the key of the one application that was asked about.
use crate::{
    crypto,
    identity::{self, Identity},
    prompt::{self, Question},
    provider::{Metadata, PORTAL_SCHEMA},
    session::{Half, Wire, DH, PLAIN},
    source::{Payload, ROOT},
    vault::{self, AppBox, Entry, Error, Guard, Index, IndexApp, Policy, Store, MAX_VALUE},
};
use futures_channel::oneshot;
use orbit_auth::Secret;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use zbus::{
    message::Header, object_server::SignalEmitter, Connection, OwnedObjectPath as Path,
    OwnedVariant, Proxy, Variant,
};

const COLLECTION: &str = "/org/freedesktop/secrets/collection/kryorbit";
const VOLATILE: &str = "/org/freedesktop/secrets/collection/session";
const ALIASES: &str = "/org/freedesktop/secrets/aliases";
const SESSIONS: &str = "/org/freedesktop/secrets/session";
const PROMPTS: &str = "/org/freedesktop/secrets/prompt";
pub const PORTAL: &str = "/org/freedesktop/portal/desktop";
/// After "Cancel", so a program that asks again at once does not nag, and
/// one that wants to write a new key right away cannot.
const REST: Duration = Duration::from_secs(30);
/// Requests of one connection that are worked on at once. More of them wait.
const LANE: usize = 8;
/// The same for all connections, and for dialogs waiting for their turn.
const ALL: usize = 256;
/// Bytes of items for this session only, per program and for all of them.
const VOLATILE_OWN: usize = 4 << 20;
const VOLATILE_ALL: usize = 64 << 20;
/// How long a portal client may take to read its key.
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.Secret.Error")]
pub enum Fail {
    #[zbus(error)]
    ZBus(zbus::Error),
    IsLocked(String),
    NoSession(String),
    NoSuchObject(String),
}
type Result<T> = std::result::Result<T, Fail>;
type Attributes = HashMap<String, String>;
type Payloads = HashMap<Path, Payload>;
fn bad(text: &str) -> Fail {
    Fail::ZBus(zbus::fdo::Error::InvalidArgs(text.into()).into())
}
fn failed() -> Fail {
    Fail::ZBus(zbus::fdo::Error::Failed("The keyring cannot be read".into()).into())
}
fn locked() -> Fail {
    Fail::IsLocked("Not allowed yet, unlock it first".into())
}
fn missing() -> Fail {
    Fail::NoSuchObject("No such object".into())
}
impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        tracing::warn!(error = ?e, "request failed");
        failed()
    }
}
fn path(s: &str) -> Result<Path> {
    Path::try_from(s).map_err(|_| failed())
}
fn item_path(id: &str) -> Result<Path> {
    path(&format!("{COLLECTION}/{id}"))
}

#[derive(Clone)]
struct Caller {
    sender: String,
    identity: Identity,
}
struct Session {
    sender: String,
    wire: Arc<Wire>,
}
struct Prompt {
    who: Caller,
    objects: Vec<Path>,
    /// Each one is asked once.
    started: bool,
    /// Set once the dialog runs; taking it closes the dialog.
    _running: Option<prompt::Handle>,
}
#[derive(Default)]
struct State {
    /// Keys of open applications by application ID.
    open: HashMap<String, (crypto::Key32, bool)>,
    sessions: HashMap<u64, Session>,
    prompts: HashMap<u64, Prompt>,
    rest: HashMap<Identity, Instant>,
    /// Items for this session only, per program.
    volatile: HashMap<Identity, Vec<Entry>>,
    callers: HashMap<String, Identity>,
    lanes: HashMap<String, Lane>,
    next: u64,
}
#[derive(Default)]
struct Lane {
    running: usize,
    waiting: VecDeque<oneshot::Sender<Slot>>,
}
/// The right to work on one request. Going out of scope passes it on.
struct Slot {
    core: Shared,
    sender: String,
}
impl Drop for Slot {
    fn drop(&mut self) {
        let next = {
            let mut s = self.core.state();
            let Some(lane) = s.lanes.get_mut(&self.sender) else {
                return;
            };
            let mut next = lane.waiting.pop_front();
            while next.as_ref().is_some_and(oneshot::Sender::is_canceled) {
                next = lane.waiting.pop_front();
            }
            if next.is_none() {
                lane.running -= 1;
                if lane.running == 0 {
                    s.lanes.remove(&self.sender);
                }
            }
            next
        };
        if let Some(next) = next {
            let _ = next.send(Self {
                core: self.core.clone(),
                sender: std::mem::take(&mut self.sender),
            });
        }
    }
}
pub struct Core {
    store: Store,
    state: Mutex<State>,
    /// One dialog at a time.
    asking: Mutex<()>,
    /// One request at a time works on the files. Who waits here is woken,
    /// so no program can keep the others out.
    turn: Mutex<()>,
    /// One permanent permission at a time is opened.
    granting: Mutex<()>,
    /// Two first requests of a sandboxed program must not make two keys.
    making: Mutex<()>,
}
fn hold<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
type Shared = Arc<Core>;
struct Info {
    label: String,
    attrs: Attributes,
    created: u64,
    modified: u64,
    locked: bool,
}
impl Info {
    fn of(e: &Entry) -> Self {
        let m = e.service.clone().unwrap_or_default();
        Self {
            label: e.name.clone(),
            attrs: m.attrs,
            created: m.created,
            modified: m.modified,
            locked: false,
        }
    }
    /// That it exists is all a program learns before it is allowed.
    fn hidden() -> Self {
        Self {
            label: String::new(),
            attrs: HashMap::new(),
            created: 0,
            modified: 0,
            locked: true,
        }
    }
}
/// An application whose key is there, with its box and the lock on the files.
struct Opened<'a> {
    // Dropped in this order.
    g: Guard,
    _turn: MutexGuard<'a, ()>,
    app: String,
    key: crypto::Key32,
    b: AppBox,
}
/// What there is for a program, read once for a whole request.
#[derive(Default)]
struct Look {
    b: Option<AppBox>,
    index: Index,
}
impl Look {
    fn item(&self, who: &Identity, id: &str) -> Result<&Entry> {
        let own = self.b.iter().flat_map(|b| &b.items).find(|e| e.id == id);
        if let Some(e) = own {
            return Ok(e);
        }
        let i = &self.index;
        let mine = |a: &IndexApp| i.has(Some(&a.id), id);
        let known = i.has(None, id)
            || match i.app(who) {
                Some(a) => mine(a),
                // Moved or updated. The dialog can still hand it over.
                None => i.successor(who, &[id.to_owned()]).is_some_and(mine),
            };
        Err(if known { locked() } else { missing() })
    }
}
/// What an item takes in memory, roughly.
fn size(e: &Entry) -> usize {
    let attrs = e.attrs().into_iter().flatten();
    let attrs: usize = attrs.map(|(k, v)| k.len() + v.len() + 64).sum();
    e.value.len() + e.name.len() + attrs + 256
}
fn unique(list: Vec<Path>) -> Result<Vec<Path>> {
    if list.len() > vault::MAX {
        return Err(bad("Too many objects"));
    }
    let mut seen = HashSet::new();
    Ok(list
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect())
}
fn matches(e: &Entry, attrs: &Attributes) -> bool {
    e.attrs()
        .is_some_and(|a| attrs.iter().all(|(k, v)| a.get(k) == Some(v)))
}
fn check_label(s: &str) -> Result<()> {
    if s.chars().count() > 1024 || s.contains('\0') {
        return Err(bad("Label too long"));
    }
    Ok(())
}
fn check_attrs(a: &Attributes) -> Result<()> {
    if a.len() > 64 || a.iter().any(|(k, v)| k.len() > 1024 || v.len() > 8192) {
        return Err(bad("Too many or too long attributes"));
    }
    Ok(())
}
impl Core {
    pub fn new(store: Store) -> Shared {
        Arc::new(Self {
            store,
            state: Mutex::default(),
            asking: Mutex::default(),
            turn: Mutex::default(),
            granting: Mutex::default(),
            making: Mutex::default(),
        })
    }
    fn state(&self) -> MutexGuard<'_, State> {
        hold(&self.state)
    }
    async fn slot(self: &Arc<Self>, sender: &str) -> Result<Slot> {
        let turn = {
            let mut s = self.state();
            let all: usize = s.lanes.values().map(|l| l.running).sum();
            let lane = s.lanes.entry(sender.to_owned()).or_default();
            if lane.running >= LANE {
                let (tx, rx) = oneshot::channel();
                lane.waiting.push_back(tx);
                Some(rx)
            } else if all >= ALL {
                if lane.running == 0 {
                    s.lanes.remove(sender);
                }
                let text = "Too many requests".into();
                return Err(Fail::ZBus(zbus::fdo::Error::LimitsExceeded(text).into()));
            } else {
                lane.running += 1;
                None
            }
        };
        match turn {
            Some(turn) => turn.await.map_err(|_| failed()),
            None => Ok(Slot {
                core: self.clone(),
                sender: sender.to_owned(),
            }),
        }
    }
    /// File access and dialogs run beside the bus, which goes on answering.
    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        sender: &str,
        f: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let slot = self.slot(sender).await?;
        let (tx, rx) = oneshot::channel();
        std::thread::Builder::new()
            .name("kryorbit-work".into())
            .spawn(move || {
                let result = f(&slot.core);
                drop(slot);
                let _ = tx.send(result);
            })
            .map_err(|_| failed())?;
        rx.await.map_err(|_| failed())?
    }
    /// The screen was locked: only permanent permissions go on.
    pub fn lock(&self) {
        self.state().open.retain(|_, (_, always)| *always);
    }
    fn index(&self) -> Result<Index> {
        // A replaced file is complete at any time, no lock needed.
        Ok(self.store.index()?)
    }
    fn key(&self, who: &Identity, index: &Index) -> Result<Option<(String, crypto::Key32)>> {
        let Some(app) = index.app(who) else {
            return Ok(None);
        };
        if app.broken {
            return Err(Error::Invalid.into());
        }
        if let Some((key, _)) = self.state().open.get(&app.id) {
            return Ok(Some((app.id.clone(), key.clone())));
        }
        if app.policy != Policy::Always {
            return Ok(None);
        }
        let _one = hold(&self.granting);
        if let Some((key, _)) = self.state().open.get(&app.id) {
            return Ok(Some((app.id.clone(), key.clone())));
        }
        match self.store.read_grant(&app.id) {
            Ok(key) => {
                self.state()
                    .open
                    .insert(app.id.clone(), (key.clone(), true));
                Ok(Some((app.id.clone(), key)))
            }
            Err(e) => {
                tracing::warn!(error = ?e, "permanent permission not usable");
                Ok(None)
            }
        }
    }
    fn open(&self, who: &Identity) -> Result<Option<Opened<'_>>> {
        let Some((app, key)) = self.key(who, &self.index()?)? else {
            return Ok(None);
        };
        let turn = hold(&self.turn);
        let g = self.store.guard()?;
        // Taken away while waiting.
        if self.index()?.app(who).is_none_or(|a| a.id != app) {
            return Ok(None);
        }
        match self.store.read_box(&g, &app, &key) {
            Ok(b) => Ok(Some(Opened {
                g,
                _turn: turn,
                app,
                key,
                b,
            })),
            Err(Error::Auth) => {
                // Its key was changed because a permission was taken back.
                self.state().open.remove(&app);
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn look(&self, who: &Identity) -> Result<Look> {
        let b = self.open(who)?.map(|o| o.b);
        Ok(Look {
            b,
            index: self.index()?,
        })
    }
    fn write(&self, o: &Opened<'_>) -> Result<()> {
        Ok(self.store.write_box(&o.g, &o.app, &o.key, &o.b)?)
    }
    /// Usable and locked items. Something locked is always reported: a
    /// program that believes its key is gone makes a new one.
    fn search(&self, who: &Identity, attrs: &Attributes) -> Result<(Vec<Path>, Vec<Path>)> {
        let mut open = vec![];
        for e in self.state().volatile.get(who).into_iter().flatten() {
            if matches(e, attrs) {
                open.push(path(&format!("{VOLATILE}/{}", e.id))?);
            }
        }
        let Look { b, index } = self.look(who)?;
        let app = index.app(who).or_else(|| index.successor(who, &[]));
        let mut ids = vec![];
        if let Some(b) = &b {
            let found = b.items.iter().filter(|e| matches(e, attrs));
            // The newest first, as programs often take the first one.
            let mut found: Vec<_> = found.collect();
            found.sort_by_key(|e| std::cmp::Reverse(e.modified()));
            for e in found {
                open.push(item_path(&e.id)?);
            }
        } else if let Some(a) = app {
            ids = index.find(Some(&a.id), attrs);
        }
        if open.is_empty() && ids.is_empty() && !attrs.is_empty() {
            ids = index.find(None, attrs);
            ids.retain(|i| app.is_none_or(|a| !a.hidden.contains(i)));
            if ids.is_empty() && app.is_none() {
                ids = index.orphans(who, attrs);
            }
        }
        let shut = ids.iter().map(|i| item_path(i)).collect::<Result<_>>()?;
        Ok((open, shut))
    }
    fn items(&self, who: &Identity) -> Result<Vec<Path>> {
        let (mut a, b) = self.search(who, &Attributes::new())?;
        a.extend(b);
        a.retain(|p| p.as_str().starts_with(COLLECTION));
        Ok(a)
    }
    /// Runs `f` on an item the program may use.
    fn with<T>(&self, who: &Identity, at: &str, f: impl FnOnce(&Entry) -> T) -> Result<T> {
        let look = match item_id(at) {
            Ok(_) => self.look(who)?,
            Err(_) => Look::default(),
        };
        self.with_in(&look, who, at, f)
    }
    fn with_in<T>(
        &self,
        look: &Look,
        who: &Identity,
        at: &str,
        f: impl FnOnce(&Entry) -> T,
    ) -> Result<T> {
        if let Some(id) = at.strip_prefix(VOLATILE).and_then(|s| s.strip_prefix('/')) {
            let s = self.state();
            let e = s
                .volatile
                .get(who)
                .and_then(|l| l.iter().find(|e| e.id == id));
            return e.map(f).ok_or_else(missing);
        }
        look.item(who, item_id(at)?).map(f)
    }
    fn info(&self, who: &Identity, at: &str) -> Result<Info> {
        match self.with(who, at, Info::of) {
            Err(Fail::IsLocked(_)) => Ok(Info::hidden()),
            other => other,
        }
    }
    fn secret(&self, who: &Identity, at: &str) -> Result<(Secret, String)> {
        self.with(who, at, |e| {
            let mime = e.service.as_ref().map_or("", |m| m.mime.as_str());
            (Secret::from_bytes(e.value.expose()), mime.to_owned())
        })
    }
    /// Changes an item. Returning `false` removes it.
    fn change(&self, who: &Identity, at: &str, f: impl FnOnce(&mut AppBox, usize)) -> Result<()> {
        if let Some(id) = at.strip_prefix(VOLATILE).and_then(|s| s.strip_prefix('/')) {
            let mut s = self.state();
            let list = s.volatile.get_mut(who).ok_or_else(missing)?;
            let i = list.iter().position(|e| e.id == id).ok_or_else(missing)?;
            let before = list[i].copy();
            let mut b = AppBox {
                items: std::mem::take(list),
                old: vec![],
            };
            f(&mut b, i);
            *list = b.items;
            let same = list.get(i).filter(|e| e.id == before.id);
            if same.is_some_and(|e| size(e) > size(&before)) {
                if let Err(e) = s.room(who, 0) {
                    if let Some(l) = s.volatile.get_mut(who) {
                        l[i] = before;
                    }
                    return Err(e);
                }
            }
            return Ok(());
        }
        let id = item_id(at)?;
        // Says whether it is locked or unknown.
        self.with(who, at, |_| ())?;
        let mut o = self.open(who)?.ok_or_else(locked)?;
        let i =
            o.b.items
                .iter()
                .position(|e| e.id == id)
                .ok_or_else(missing)?;
        f(&mut o.b, i);
        self.write(&o)
    }
    fn create(
        &self,
        who: &Identity,
        volatile: bool,
        name: String,
        attrs: Attributes,
        (value, mime): (Secret, String),
        replace: bool,
    ) -> Result<(Path, bool)> {
        check_label(&name)?;
        check_attrs(&attrs)?;
        let now = vault::now();
        let mut entry = Entry {
            id: crypto::id()?,
            name,
            value,
            program: None,
            service: Some(Metadata {
                attrs,
                mime,
                created: now,
                modified: now,
                ..Default::default()
            }),
            automatic: None,
        };
        if volatile {
            let mut s = self.state();
            let list = s.volatile.entry(who.clone()).or_default();
            if replace {
                list.retain(|e| e.attrs() != entry.attrs());
            }
            if list.len() >= 1024 {
                return Err(bad("Too many items"));
            }
            s.room(who, size(&entry))?;
            let at = path(&format!("{VOLATILE}/{}", entry.id))?;
            s.volatile.entry(who.clone()).or_default().push(entry);
            return Ok((at, true));
        }
        let mut o = self.open(who)?.ok_or_else(locked)?;
        let same = o.b.items.iter().position(|e| e.attrs() == entry.attrs());
        let Some(i) = same.filter(|_| replace) else {
            let at = item_path(&entry.id)?;
            o.b.items.push(entry);
            self.write(&o)?;
            return Ok((at, true));
        };
        let old = o.b.items.remove(i);
        let at = item_path(&old.id)?;
        entry.id.clone_from(&old.id);
        if let (Some(new), Some(m)) = (&mut entry.service, &old.service) {
            new.created = m.created;
            new.origin.clone_from(&m.origin);
        }
        if !old.value.ct_eq(entry.value.expose()) {
            o.b.retire(old);
        }
        o.b.items.insert(i, entry);
        self.write(&o)?;
        Ok((at, false))
    }
    /// What is open of `objects`, and what a dialog has to be asked for.
    fn split(&self, who: &Identity, objects: Vec<Path>) -> Result<(Vec<Path>, Vec<Path>)> {
        let (mut open, mut shut) = (vec![], vec![]);
        let objects = unique(objects)?;
        let look = self.look(who)?;
        for p in objects {
            let at = p.as_str();
            if is_volatile(at) {
                open.push(p);
            } else if is_collection(at) {
                match look.b {
                    Some(_) => open.push(p),
                    None => shut.push(p),
                }
            } else {
                match self.with_in(&look, who, at, |_| ()) {
                    Ok(()) => open.push(p),
                    Err(Fail::IsLocked(_)) => shut.push(p),
                    Err(Fail::NoSuchObject(_)) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok((open, shut))
    }
    /// Shows the dialog and waits for it. `None` if the user said no.
    fn ask(&self, id: Option<u64>, who: &Identity, objects: &[Path]) -> Result<Option<Vec<Path>>> {
        // Another dialog may have answered this one as well.
        let _turn = hold(&self.asking);
        // Dismissed while waiting for its turn.
        let gone = |id| !self.state().prompts.contains_key(&id);
        if id.is_some_and(gone) {
            return Ok(None);
        }
        let (open, shut) = self.split(who, objects.to_vec())?;
        if shut.is_empty() {
            return Ok(Some(open));
        }
        if self
            .state()
            .rest
            .get(who)
            .is_some_and(|t| t.elapsed() < REST)
        {
            return Ok(None);
        }
        let items = shut
            .iter()
            .filter_map(|p| item_id(p.as_str()).ok().map(str::to_owned))
            .collect();
        let mut dialog = prompt::start(&Question {
            identity: who.clone(),
            items,
        })?;
        if let Some(id) = id {
            match self.state().prompts.get_mut(&id) {
                Some(p) => p._running = dialog.handle(),
                // Closes it, so waiting for it takes no time.
                None => drop(dialog.handle()),
            }
        }
        let Some(answer) = dialog.wait() else {
            self.state().rest.insert(who.clone(), Instant::now());
            return Ok(None);
        };
        let index = self.index()?;
        let app = index.app(who).filter(|a| a.id == answer.app);
        let app = app.ok_or(Error::Changed)?;
        let key = vault::as_key(&answer.key)?;
        let always = app.policy == Policy::Always;
        self.state().open.insert(app.id.clone(), (key, always));
        self.state().rest.remove(who);
        let (open, _) = self.split(who, objects.to_vec())?;
        Ok(Some(open))
    }
    /// The one key a sandboxed program or portal client has.
    fn portal_key(&self, who: &Identity, app: &str) -> Result<Secret> {
        let attrs = HashMap::from([("app_id".to_owned(), app.to_owned())]);
        // Asked at most twice: for the permission, then for a found key.
        for _ in 0..3 {
            let one = hold(&self.making);
            let (open, shut) = self.search(who, &attrs)?;
            if let Some(p) = open.first() {
                return Ok(self.secret(who, p.as_str())?.0);
            }
            let ask = if shut.is_empty() {
                if self.open(who)?.is_some() {
                    let mut attrs = attrs;
                    attrs.insert("xdg:schema".into(), PORTAL_SCHEMA.into());
                    let value = Secret::from_bytes(&crypto::random::<64>()?[..]);
                    let copy = Secret::from_bytes(value.expose());
                    let name = format!("Application key for {app}");
                    let mime = "application/octet-stream".to_owned();
                    self.create(who, false, name, attrs, (value, mime), false)?;
                    return Ok(copy);
                }
                vec![path(COLLECTION)?]
            } else {
                shut
            };
            drop(one);
            if self.ask(None, who, &ask)?.is_none() {
                break;
            }
        }
        Err(locked())
    }
    /// A connection is gone, and with it everything it held.
    fn forget(&self, name: &str) {
        let mut s = self.state();
        s.callers.remove(name);
        s.sessions.retain(|_, x| x.sender != name);
        s.prompts.retain(|_, p| p.who.sender != name);
    }

    async fn caller(self: &Arc<Self>, c: &Connection, h: &Header<'_>) -> Result<Caller> {
        let name = h.sender().ok_or_else(failed)?.to_string();
        self.caller_named(c, name).await
    }
    async fn caller_named(self: &Arc<Self>, c: &Connection, sender: String) -> Result<Caller> {
        // Unique names are never given out twice.
        let known = self.state().callers.get(&sender).cloned();
        if let Some(identity) = known {
            return Ok(Caller { sender, identity });
        }
        let bus = bus(c).await?;
        let pid: u32 = bus
            .call("GetConnectionUnixProcessID", &(sender.as_str(),))
            .await?;
        let name = sender.clone();
        let look = move |core: &Self| {
            // Another request of the same connection was faster.
            if let Some(known) = core.state().callers.get(&name) {
                return Ok(known.clone());
            }
            identity::of_process(pid).map_err(|_| {
                tracing::warn!(pid, "program not recognised");
                Fail::ZBus(zbus::fdo::Error::AccessDenied("Unknown program".into()).into())
            })
        };
        let identity = self.blocking(&sender, look).await?;
        // Still the same process if the connection is still there.
        let alive: bool = bus.call("NameHasOwner", &(sender.as_str(),)).await?;
        if !alive {
            return Err(failed());
        }
        self.state()
            .callers
            .insert(sender.clone(), identity.clone());
        Ok(Caller { sender, identity })
    }
    fn wire(&self, who: &Caller, session: &Path) -> Result<Arc<Wire>> {
        let id = number(session.as_str(), SESSIONS);
        let s = self.state();
        id.and_then(|id| s.sessions.get(&id))
            .filter(|x| x.sender == who.sender)
            .map(|x| x.wire.clone())
            .ok_or_else(|| Fail::NoSession("No such session".into()))
    }
    fn unwrap(&self, who: &Caller, p: Payload) -> Result<(Secret, String)> {
        let (session, params, data, mime) = p;
        let wire = self.wire(who, &session)?;
        if mime.len() > 256 || data.len() > MAX_VALUE + 16 {
            return Err(bad("Secret too large"));
        }
        let value = wire
            .open(&params, data)
            .map_err(|_| bad("Secret not readable"))?;
        if value.len() > MAX_VALUE {
            return Err(bad("Secret too large"));
        }
        Ok((Secret::from_bytes(&value), mime))
    }
    fn wrap(&self, who: &Caller, session: &Path, at: &str) -> Result<Payload> {
        let wire = self.wire(who, session)?;
        let (value, mime) = self.secret(&who.identity, at)?;
        let (params, data) = wire.seal(value.expose())?;
        Ok((session.clone(), params, data, mime))
    }
    /// Everything of `items` the program may read right now.
    fn wrap_all(&self, who: &Caller, session: &Path, items: Vec<Path>) -> Result<Payloads> {
        let wire = self.wire(who, session)?;
        let items = unique(items)?;
        let look = self.look(&who.identity)?;
        let mut out = HashMap::new();
        for item in items {
            let sealed = self.with_in(&look, &who.identity, item.as_str(), |e| {
                let mime = e.service.as_ref().map_or("", |m| m.mime.as_str());
                Ok((wire.seal(e.value.expose())?, mime.to_owned()))
            });
            match sealed.and_then(|r: Result<_>| r) {
                Ok(((params, data), mime)) => {
                    out.insert(item, (session.clone(), params, data, mime));
                }
                Err(Fail::IsLocked(_) | Fail::NoSuchObject(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}
impl State {
    /// Whether `who` may keep `more` bytes for this session.
    fn room(&self, who: &Identity, more: usize) -> Result<()> {
        let sum = |l: &Vec<Entry>| l.iter().map(size).sum::<usize>();
        let own = self.volatile.get(who).map_or(0, sum) + more;
        let all = self.volatile.values().map(sum).sum::<usize>() + more;
        if own > VOLATILE_OWN || all > VOLATILE_ALL {
            return Err(bad("Too much for one session"));
        }
        Ok(())
    }
}
/// Gives a value to a client that may never read it.
fn hand_over(fd: std::os::fd::OwnedFd, value: &[u8]) -> std::io::Result<()> {
    use std::{
        io::{Error as E, ErrorKind, Write},
        os::{
            fd::AsRawFd,
            unix::{
                fs::{FileTypeExt, OpenOptionsExt},
                net::UnixStream,
            },
        },
    };
    let file = std::fs::File::from(fd);
    let kind = file.metadata()?.file_type();
    let end = Instant::now() + PATIENCE;
    let mut out: Box<dyn Write> = if kind.is_fifo() {
        // Opened again, because the flags of the client's end are its own.
        let own = format!("/proc/self/fd/{}", file.as_raw_fd());
        let mut o = std::fs::OpenOptions::new();
        Box::new(o.write(true).custom_flags(libc::O_NONBLOCK).open(own)?)
    } else if kind.is_socket() {
        let s = UnixStream::from(std::os::fd::OwnedFd::from(file.try_clone()?));
        s.set_write_timeout(Some(Duration::from_millis(100)))?;
        Box::new(s)
    } else {
        return Err(E::from(ErrorKind::InvalidInput));
    };
    let mut rest = value;
    while !rest.is_empty() {
        match out.write(rest) {
            Ok(0) => return Err(E::from(ErrorKind::WriteZero)),
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn is_collection(at: &str) -> bool {
    at == COLLECTION
        || at
            .strip_prefix(ALIASES)
            .is_some_and(|a| matches!(a, "/default" | "/login"))
}
fn is_volatile(at: &str) -> bool {
    at == VOLATILE || at.strip_prefix(ALIASES) == Some("/session")
}
fn item_id(at: &str) -> Result<&str> {
    let id = at
        .strip_prefix(COLLECTION)
        .and_then(|s| s.strip_prefix('/'));
    id.filter(|s| crypto::valid_id(s)).ok_or_else(missing)
}
fn number(at: &str, base: &str) -> Option<u64> {
    at.strip_prefix(base)?.strip_prefix("/n")?.parse().ok()
}
fn here(h: &Header<'_>) -> String {
    h.path().map(|p| p.as_str().to_owned()).unwrap_or_default()
}
async fn bus(c: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(
        c,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
}
/// Only the program concerned hears about its items.
async fn tell(c: &Connection, who: &Caller, at: &str, signal: &'static str, item: &Path) {
    let result = async {
        SignalEmitter::new(c, at)?
            .set_destination(who.sender.as_str().try_into()?)
            .emit("org.freedesktop.Secret.Collection", signal, &(item,))
            .await
    };
    if let Err(e) = result.await {
        tracing::debug!("signal not sent: {e}");
    }
}

struct ServiceObject(Shared);
#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl ServiceObject {
    #[zbus(property)]
    fn collections(&self) -> Result<Vec<Path>> {
        Ok(vec![path(COLLECTION)?, path(VOLATILE)?])
    }
    async fn open_session(
        &self,
        algorithm: String,
        input: OwnedVariant,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(OwnedVariant, Path)> {
        let who = self.0.caller(c, &h).await?;
        let (output, wire) = match algorithm.as_str() {
            PLAIN => (Variant::from(""), Wire::Plain),
            DH => {
                let peer = Vec::<u8>::try_from(input).map_err(|_| bad("Key expected"))?;
                let half = Half::new()?;
                let public = Variant::from(half.public.clone());
                (public, half.finish(&peer).map_err(|_| bad("Bad key"))?)
            }
            _ => {
                let text = "Unknown algorithm".into();
                return Err(Fail::ZBus(zbus::fdo::Error::NotSupported(text).into()));
            }
        };
        let output = OwnedVariant::try_from(output).map_err(|_| failed())?;
        let mut s = self.0.state();
        if s.sessions
            .values()
            .filter(|x| x.sender == who.sender)
            .count()
            >= 256
        {
            return Err(bad("Too many sessions"));
        }
        s.next += 1;
        let id = s.next;
        s.sessions.insert(
            id,
            Session {
                sender: who.sender,
                wire: Arc::new(wire),
            },
        );
        Ok((output, path(&format!("{SESSIONS}/n{id}"))?))
    }
    /// There is one keyring. Programs that want their own get this one.
    async fn create_collection(
        &self,
        _properties: HashMap<String, OwnedVariant>,
        _alias: String,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Path, Path)> {
        self.0.caller(c, &h).await?;
        Ok((path(COLLECTION)?, path("/")?))
    }
    async fn search_items(
        &self,
        attributes: Attributes,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Vec<Path>, Vec<Path>)> {
        let who = self.0.caller(c, &h).await?;
        let search = move |core: &Core| core.search(&who.identity, &attributes);
        self.0.blocking(&who.sender, search).await
    }
    async fn unlock(
        &self,
        objects: Vec<Path>,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Vec<Path>, Path)> {
        let who = self.0.caller(c, &h).await?;
        let sender = who.sender.clone();
        let unlock = move |core: &Core| {
            let (open, shut) = core.split(&who.identity, objects)?;
            if shut.is_empty() {
                return Ok((open, path("/")?));
            }
            let mut s = core.state();
            if s.prompts
                .values()
                .filter(|p| p.who.sender == who.sender)
                .count()
                >= 64
            {
                return Err(bad("Too many prompts"));
            }
            s.next += 1;
            let id = s.next;
            let prompt = Prompt {
                who,
                objects: shut,
                started: false,
                _running: None,
            };
            s.prompts.insert(id, prompt);
            Ok((open, path(&format!("{PROMPTS}/n{id}"))?))
        };
        self.0.blocking(&sender, unlock).await
    }
    /// A program can only lock itself.
    async fn lock(
        &self,
        objects: Vec<Path>,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Vec<Path>, Path)> {
        let who = self.0.caller(c, &h).await?;
        let app = self.0.index()?.app(&who.identity).map(|a| a.id.clone());
        if let Some(app) = app {
            self.0.state().open.remove(&app);
        }
        Ok((objects, path("/")?))
    }
    async fn get_secrets(
        &self,
        items: Vec<Path>,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<Payloads> {
        let who = self.0.caller(c, &h).await?;
        let sender = who.sender.clone();
        let read = move |core: &Core| core.wrap_all(&who, &session, items);
        self.0.blocking(&sender, read).await
    }
    fn read_alias(&self, name: &str) -> Result<Path> {
        path(match name {
            "default" | "login" => COLLECTION,
            "session" => VOLATILE,
            _ => "/",
        })
    }
    fn set_alias(&self, name: &str, collection: Path) -> Result<()> {
        if self.read_alias(name)? == collection {
            return Ok(());
        }
        let text = "There is only one keyring".into();
        Err(Fail::ZBus(zbus::fdo::Error::NotSupported(text).into()))
    }
}

/// Serves the keyring, the one of the session and the aliases of both.
/// What a property says depends on who asks, so changes are not broadcast.
struct CollectionObject(Shared);
impl CollectionObject {
    fn at(h: &Header<'_>) -> Result<bool> {
        let at = here(h);
        if is_volatile(&at) {
            Ok(true)
        } else if is_collection(&at) {
            Ok(false)
        } else {
            Err(missing())
        }
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl CollectionObject {
    #[zbus(property(emits_changed_signal = "false"))]
    async fn items(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<Vec<Path>> {
        let h = h.ok_or_else(failed)?;
        let volatile = Self::at(&h)?;
        let who = self.0.caller(c, &h).await?;
        let items = move |core: &Core| {
            if !volatile {
                return core.items(&who.identity);
            }
            let s = core.state();
            let list = s.volatile.get(&who.identity).into_iter().flatten();
            list.map(|e| path(&format!("{VOLATILE}/{}", e.id)))
                .collect()
        };
        self.0.blocking(&who.sender, items).await
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn label(&self, #[zbus(header)] h: Option<Header<'_>>) -> Result<String> {
        let volatile = Self::at(&h.ok_or_else(failed)?)?;
        Ok(if volatile { "session" } else { "Kryorbit" }.into())
    }
    #[zbus(property)]
    fn set_label(&mut self, _label: String) -> zbus::Result<()> {
        Err(zbus::fdo::Error::PropertyReadOnly("Label".into()).into())
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn locked(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<bool> {
        let h = h.ok_or_else(failed)?;
        if Self::at(&h)? {
            return Ok(false);
        }
        let who = self.0.caller(c, &h).await?;
        let locked = move |core: &Core| Ok(core.open(&who.identity)?.is_none());
        self.0.blocking(&who.sender, locked).await
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn created(&self) -> u64 {
        0
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn modified(&self) -> u64 {
        0
    }
    fn delete(&self) -> Result<Path> {
        let text = "The keyring cannot be deleted".into();
        Err(Fail::ZBus(zbus::fdo::Error::NotSupported(text).into()))
    }
    async fn search_items(
        &self,
        attributes: Attributes,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<Vec<Path>> {
        let base = if Self::at(&h)? { VOLATILE } else { COLLECTION };
        let who = self.0.caller(c, &h).await?;
        let search = move |core: &Core| {
            let (mut open, shut) = core.search(&who.identity, &attributes)?;
            open.extend(shut);
            open.retain(|p| p.as_str().starts_with(base));
            Ok(open)
        };
        self.0.blocking(&who.sender, search).await
    }
    async fn create_item(
        &self,
        mut properties: HashMap<String, OwnedVariant>,
        secret: Payload,
        replace: bool,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Path, Path)> {
        let volatile = Self::at(&h)?;
        let who = self.0.caller(c, &h).await?;
        let secret = self.0.unwrap(&who, secret)?;
        let label = properties.remove("org.freedesktop.Secret.Item.Label");
        let label = label
            .and_then(|v| String::try_from(v).ok())
            .unwrap_or_default();
        let attrs = match properties.remove("org.freedesktop.Secret.Item.Attributes") {
            Some(v) => Attributes::try_from(v).map_err(|_| bad("Attributes"))?,
            None => Attributes::new(),
        };
        let by = who.identity.clone();
        let create = move |core: &Core| core.create(&by, volatile, label, attrs, secret, replace);
        let (item, new) = self.0.blocking(&who.sender, create).await?;
        let signal = if new { "ItemCreated" } else { "ItemChanged" };
        let at = if volatile { VOLATILE } else { COLLECTION };
        tell(c, &who, at, signal, &item).await;
        Ok((item, path("/")?))
    }
}

struct ItemObject(Shared);
impl ItemObject {
    async fn info(&self, c: &Connection, h: Option<Header<'_>>) -> Result<Info> {
        let h = h.ok_or_else(failed)?;
        let who = self.0.caller(c, &h).await?;
        let at = here(&h);
        let info = move |core: &Core| core.info(&who.identity, &at);
        self.0.blocking(&who.sender, info).await
    }
    async fn change(
        &self,
        c: &Connection,
        h: &Header<'_>,
        f: impl FnOnce(&mut AppBox, usize) + Send + 'static,
        signal: &'static str,
    ) -> Result<()> {
        let who = self.0.caller(c, h).await?;
        let (at, by) = (here(h), who.identity.clone());
        let item = path(&at)?;
        let change = move |core: &Core| core.change(&by, &at, f);
        self.0.blocking(&who.sender, change).await?;
        let volatile = item.as_str().starts_with(VOLATILE);
        let base = if volatile { VOLATILE } else { COLLECTION };
        tell(c, &who, base, signal, &item).await;
        Ok(())
    }
}
fn touch(b: &mut AppBox, i: usize) -> Option<&mut Metadata> {
    let m = b.items.get_mut(i)?.service.as_mut()?;
    m.modified = vault::now();
    Some(m)
}
#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl ItemObject {
    #[zbus(property(emits_changed_signal = "false"))]
    async fn locked(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<bool> {
        Ok(self.info(c, h).await?.locked)
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn attributes(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<Attributes> {
        Ok(self.info(c, h).await?.attrs)
    }
    #[zbus(property)]
    async fn set_attributes(
        &self,
        value: Attributes,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<()> {
        check_attrs(&value)?;
        let set = |b: &mut AppBox, i| {
            if let Some(m) = touch(b, i) {
                m.attrs = value;
            }
        };
        self.change(c, &h.ok_or_else(failed)?, set, "ItemChanged")
            .await
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn label(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<String> {
        Ok(self.info(c, h).await?.label)
    }
    #[zbus(property)]
    async fn set_label(
        &self,
        value: String,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<()> {
        check_label(&value)?;
        let set = |b: &mut AppBox, i| {
            touch(b, i);
            b.items[i].name = value;
        };
        self.change(c, &h.ok_or_else(failed)?, set, "ItemChanged")
            .await
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn created(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<u64> {
        Ok(self.info(c, h).await?.created)
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn modified(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> Result<u64> {
        Ok(self.info(c, h).await?.modified)
    }
    async fn get_secret(
        &self,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<(Payload,)> {
        let who = self.0.caller(c, &h).await?;
        let (at, sender) = (here(&h), who.sender.clone());
        let read = move |core: &Core| core.wrap(&who, &session, &at);
        Ok((self.0.blocking(&sender, read).await?,))
    }
    async fn set_secret(
        &self,
        secret: Payload,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<()> {
        let who = self.0.caller(c, &h).await?;
        let (value, mime) = self.0.unwrap(&who, secret)?;
        let set = |b: &mut AppBox, i| {
            if let Some(m) = touch(b, i) {
                m.mime = mime;
            }
            if !b.items[i].value.ct_eq(value.expose()) {
                let old = b.items[i].copy();
                b.items[i].value = value;
                b.retire(old);
            }
        };
        self.change(c, &h, set, "ItemChanged").await
    }
    async fn delete(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<Path> {
        let remove = |b: &mut AppBox, i| {
            let old = b.items.remove(i);
            b.retire(old);
        };
        self.change(c, &h, remove, "ItemDeleted").await?;
        path("/")
    }
}

struct SessionObject(Shared);
#[zbus::interface(name = "org.freedesktop.Secret.Session")]
impl SessionObject {
    async fn close(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<()> {
        let who = self.0.caller(c, &h).await?;
        self.0.wire(&who, &path(&here(&h))?)?;
        if let Some(id) = number(&here(&h), SESSIONS) {
            self.0.state().sessions.remove(&id);
        }
        Ok(())
    }
}

struct PromptObject(Shared);
impl PromptObject {
    async fn id(&self, c: &Connection, h: &Header<'_>) -> Result<(u64, Caller)> {
        let who = self.0.caller(c, h).await?;
        let id = number(&here(h), PROMPTS).ok_or_else(missing)?;
        let s = self.0.state();
        let own = s
            .prompts
            .get(&id)
            .is_some_and(|p| p.who.sender == who.sender);
        if own {
            Ok((id, who))
        } else {
            Err(missing())
        }
    }
}
async fn completed(c: &Connection, who: &Caller, at: &str, open: Option<Vec<Path>>) {
    let result = async {
        let dismissed = open.is_none();
        let paths = Variant::from(open.unwrap_or_default());
        SignalEmitter::new(c, at)?
            .set_destination(who.sender.as_str().try_into()?)
            .emit(
                "org.freedesktop.Secret.Prompt",
                "Completed",
                &(dismissed, paths),
            )
            .await
    };
    if let Err(e) = result.await {
        tracing::warn!("answer not sent: {e}");
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl PromptObject {
    async fn prompt(
        &self,
        _window: String,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<()> {
        let (id, who) = self.id(c, &h).await?;
        {
            let mut s = self.0.state();
            let all = s.prompts.values().filter(|p| p.started).count();
            let p = s.prompts.get_mut(&id).ok_or_else(missing)?;
            if p.started || all >= ALL {
                return Err(bad("Already asked"));
            }
            p.started = true;
        }
        let (core, c, at) = (self.0.clone(), c.clone(), here(&h));
        std::thread::Builder::new()
            .name("kryorbit-prompt".into())
            .spawn(move || {
                let objects = core.state().prompts.get(&id).map(|p| p.objects.clone());
                let open = objects.and_then(|o| {
                    core.ask(Some(id), &who.identity, &o).unwrap_or_else(|e| {
                        tracing::warn!("question failed: {e:?}");
                        None
                    })
                });
                // Gone if it was dismissed, which sent the signal already.
                if core.state().prompts.remove(&id).is_some() {
                    zbus::block_on(completed(&c, &who, &at, open));
                }
            })
            .map_err(|_| failed())?;
        Ok(())
    }
    async fn dismiss(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> Result<()> {
        let (id, who) = self.id(c, &h).await?;
        // Dropping it closes the dialog.
        drop(self.0.state().prompts.remove(&id));
        completed(c, &who, &here(&h), None).await;
        Ok(())
    }
}

struct PortalObject(Shared);
impl PortalObject {
    /// The portal names the connection that asked in the request's path.
    async fn deliver(
        &self,
        c: &Connection,
        h: &Header<'_>,
        handle: &Path,
        app: String,
        fd: zbus::OwnedFd,
    ) -> Result<()> {
        let front = self.0.caller(c, h).await?;
        let portal = Identity::System("/usr/libexec/xdg-desktop-portal".into());
        if front.identity != portal || app.is_empty() || app.len() > 255 {
            return Err(bad("Not from the desktop portal"));
        }
        let sender = handle
            .as_str()
            .strip_prefix("/org/freedesktop/portal/desktop/request/")
            .and_then(|s| s.split('/').next())
            .ok_or_else(|| bad("Handle"))?;
        let who = self
            .0
            .caller_named(c, format!(":{}", sender.replace('_', ".")))
            .await?;
        if matches!(&who.identity, Identity::Flatpak(id) if *id != app) {
            return Err(bad("Application ID"));
        }
        let deliver = move |core: &Core| {
            let value = core.portal_key(&who.identity, &app)?;
            hand_over(fd.into(), value.expose()).map_err(|_| bad("Key not taken"))
        };
        self.0.blocking(&who.sender, deliver).await
    }
}
#[zbus::interface(name = "org.freedesktop.impl.portal.Secret")]
impl PortalObject {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
    async fn retrieve_secret(
        &self,
        handle: Path,
        app_id: String,
        fd: zbus::OwnedFd,
        _options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        let code = match self.deliver(c, &h, &handle, app_id, fd).await {
            Ok(()) => 0,
            Err(Fail::IsLocked(_)) => 1,
            Err(e) => {
                tracing::warn!("portal request failed: {e:?}");
                2
            }
        };
        (code, HashMap::new())
    }
}

/// Serves everything on a connection, without a name yet.
pub async fn serve(c: &Connection, core: &Shared) -> zbus::Result<()> {
    let o = c.object_server();
    o.at(ROOT, ServiceObject(core.clone())).await?;
    for at in [COLLECTION, VOLATILE] {
        o.at(at, CollectionObject(core.clone())).await?;
        o.at_fallback(at, ItemObject(core.clone())).await?;
    }
    o.at_fallback(ALIASES, CollectionObject(core.clone()))
        .await?;
    o.at_fallback(SESSIONS, SessionObject(core.clone())).await?;
    o.at_fallback(PROMPTS, PromptObject(core.clone())).await?;
    o.at(PORTAL, PortalObject(core.clone())).await?;
    Ok(())
}
/// Forgets connections that end. Returns when the bus is gone.
pub async fn watch(c: &Connection, core: &Shared) -> zbus::Result<()> {
    use futures_util::StreamExt;
    let bus = bus(c).await?;
    let mut changes = bus.receive_signal("NameOwnerChanged").await?;
    while let Some(m) = changes.next().await {
        let (name, _, new): (String, String, String) = match m.body().deserialize() {
            Ok(x) => x,
            Err(_) => continue,
        };
        if new.is_empty() && name.starts_with(':') {
            core.forget(&name);
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{access, prompt::tests::ANSWER, testkit, vault::Vault};
    use std::{path::PathBuf, process::Command};
    const PW: &str = "fixture-master-password";

    /// Copies of this test, each a program of its own to the service.
    struct Program(PathBuf);
    impl Program {
        fn run(&self, text: &str) -> String {
            let out = Command::new(&self.0)
                .args([
                    "--ignored",
                    "--exact",
                    "--nocapture",
                    "service::tests::program",
                ])
                .env("KRYORBIT_TEST_COMMAND", text)
                .output()
                .unwrap();
            let out = String::from_utf8(out.stdout).unwrap();
            let at = out
                .split_once("<<")
                .unwrap_or_else(|| panic!("{text}: {out}"))
                .1;
            at.split_once(">>").unwrap().0.to_owned()
        }
    }
    #[test]
    #[ignore = "called by other tests as a separate program"]
    fn program() {
        let Ok(text) = std::env::var("KRYORBIT_TEST_COMMAND") else {
            return;
        };
        testkit::assert_private();
        println!("<<{}>>", zbus::block_on(testkit::command(&text)));
    }
    struct Bench {
        dir: tempfile::TempDir,
        store: Store,
        core: Shared,
        _c: Connection,
    }
    fn answer(a: &str) {
        *ANSWER.lock().unwrap() = vec![a.to_owned()];
    }
    async fn connect(core: &Shared) -> Connection {
        let c = Connection::session().await.unwrap();
        serve(&c, core).await.unwrap();
        c.request_name(crate::source::BUS).await.unwrap();
        c
    }
    impl Bench {
        fn new() -> Self {
            testkit::assert_private();
            let dir = tempfile::tempdir().unwrap();
            std::env::set_var("KRYORBIT_TEST_DIR", dir.path());
            let store = Store::open(dir.path().join("test")).unwrap();
            let core = Core::new(store.clone());
            let c = zbus::block_on(connect(&core));
            Self {
                dir,
                store,
                core,
                _c: c,
            }
        }
        fn program(&self, name: &str) -> Program {
            let path = self.dir.path().join(name);
            std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
            Program(path)
        }
        /// The questions since the last time.
        fn asked(&self) -> Vec<String> {
            let path = self.dir.path().join("asked");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let _ = std::fs::remove_file(path);
            text.lines().map(str::to_owned).collect()
        }
        /// Like a new login: nothing in memory survives.
        fn restart(self) -> Self {
            let Self {
                dir,
                store,
                core,
                _c,
            } = self;
            zbus::block_on(_c.release_name(crate::source::BUS)).unwrap();
            drop((core, _c));
            let core = Core::new(store.clone());
            let c = zbus::block_on(connect(&core));
            Self {
                dir,
                store,
                core,
                _c: c,
            }
        }
    }
    fn quiet() -> (tempfile::TempDir, Shared) {
        let (d, s) = vault::tests::store();
        (d, Core::new(s))
    }
    fn system(p: &str) -> Identity {
        Identity::System(p.into())
    }
    #[test]
    fn requests_wait_in_the_lane_of_their_connection() {
        let (_d, core) = quiet();
        zbus::block_on(async {
            let mut running = vec![];
            for _ in 0..LANE {
                running.push(core.slot(":1.1").await.unwrap());
            }
            let mut first = Box::pin(core.slot(":1.1"));
            let mut second = Box::pin(core.slot(":1.1"));
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(futures_util::poll!(&mut second).is_pending());
            // Others are not affected.
            drop(core.slot(":1.2").await.unwrap());
            // One that went away does not keep its place.
            drop(first);
            running.pop();
            running.push(second.await.unwrap());
            assert_eq!(core.state().lanes[":1.1"].running, LANE);
            drop(running);
            assert!(core.state().lanes.is_empty());
            let mut many = vec![];
            for n in 0..ALL {
                many.push(core.slot(&format!(":2.{n}")).await.unwrap());
            }
            assert!(core.slot(":1.1").await.is_err());
            assert!(!core.state().lanes.contains_key(":1.1"));
        });
    }
    #[test]
    fn items_of_the_session_have_a_limit() {
        let (_d, core) = quiet();
        let put = |who: &str, n: usize| {
            let attrs = Attributes::from([("n".to_owned(), n.to_string())]);
            let value = (Secret::from_bytes(&vec![1; MAX_VALUE]), String::new());
            core.create(&system(who), true, "x".into(), attrs, value, false)
        };
        let fits = (0..)
            .take_while(|n| put("/usr/bin/true", *n).is_ok())
            .count();
        assert_eq!(fits, VOLATILE_OWN / MAX_VALUE - 1);
        let (at, _) = put("/usr/bin/false", 0).unwrap();
        let who = system("/usr/bin/false");
        // Growing an item counts as well, and a refusal changes nothing.
        let grow = |b: &mut AppBox, i: usize| {
            b.items[i].value = Secret::from_bytes(&vec![2; VOLATILE_OWN]);
        };
        assert!(core.change(&who, at.as_str(), grow).is_err());
        let len = core.with(&who, at.as_str(), |e| e.value.len()).unwrap();
        assert_eq!(len, MAX_VALUE);
        let remove = |b: &mut AppBox, i: usize| drop(b.items.remove(i));
        core.change(&who, at.as_str(), remove).unwrap();
        assert!(core.with(&who, at.as_str(), |_| ()).is_err());
    }
    #[test]
    fn a_program_that_moved_is_told_its_key_is_locked() {
        let (d, core) = quiet();
        let old = d.path().join("foo-1.0/foo");
        let own = |p: PathBuf| Identity::Own {
            path: p,
            digest: vec![1; 32],
        };
        let pw = Secret::from(PW);
        let g = core.store.guard().unwrap();
        let mut v = Vault::default();
        let key = core.store.create(&g, &v, &pw).unwrap();
        let policy = Policy::Password;
        let app = access::add(&core.store, &g, &mut v, &key, "Foo", own(old), policy).unwrap();
        let entry = vault::tests::entry("K", &[("n", "1")], b"kept");
        let at = item_path(&entry.id).unwrap();
        let b = AppBox {
            items: vec![entry],
            old: vec![],
        };
        core.store.save_app_box(&g, &v.apps[0], &b).unwrap();
        core.store.reindex(&g, &v).unwrap();
        drop(g);
        let attrs = Attributes::from([("n".to_owned(), "1".to_owned())]);
        let new = own(d.path().join("foo-1.1/foo"));
        let (open, shut) = core.search(&new, &attrs).unwrap();
        assert_eq!((open.len(), &shut), (0, &vec![at.clone()]));
        // This is what the dialog is started for.
        assert_eq!(core.split(&new, shut.clone()).unwrap().1, shut);
        let q = Question {
            identity: new.clone(),
            items: vec![item_id(at.as_str()).unwrap().to_owned()],
        };
        let case = prompt::Case::load(core.store.clone(), q).unwrap();
        assert_eq!(case.mode, prompt::Mode::Changed);
        assert!(case.before.as_ref().unwrap().starts_with("Foo · "));
        let step = case.submit(&pw, &Secret::new(), policy).unwrap();
        assert!(matches!(step, prompt::Step::Done(a) if a.app == app));
        // Another program learns nothing.
        let other = own(d.path().join("foo-1.1/bar"));
        let (open, shut) = core.search(&other, &attrs).unwrap();
        assert!(open.is_empty() && shut.is_empty());
        let (open, shut) = core.split(&other, vec![at]).unwrap();
        assert!(open.is_empty() && shut.is_empty());
    }
    #[test]
    fn a_client_that_does_not_read_is_given_up() {
        use std::{io::Read, os::unix::net::UnixStream};
        let (mut r, w) = std::io::pipe().unwrap();
        hand_over(w.try_clone().unwrap().into(), b"value").unwrap();
        let mut got = [0; 5];
        r.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"value");
        let (mut a, b) = UnixStream::pair().unwrap();
        hand_over(b.into(), b"value").unwrap();
        a.read_exact(&mut got).unwrap();
        // Larger than the pipe, and nobody reads.
        let since = Instant::now();
        assert!(hand_over(w.into(), &vec![0; 1 << 18]).is_err());
        assert!(since.elapsed() < PATIENCE * 2);
        let file = tempfile::tempfile().unwrap();
        assert!(hand_over(file.into(), b"value").is_err());
    }
    #[test]
    #[ignore = "run through dev/kryorbit/isolated.sh --no-keyring"]
    fn programs_are_kept_apart() {
        let t = Bench::new();
        let (a, b) = (t.program("alpha"), t.program("beta"));
        // Nobody has anything yet, and looking does not ask.
        assert_eq!(a.run("lookup n=1"), "none");
        assert!(t.asked().is_empty());
        answer(&format!("{PW} password"));
        assert_eq!(a.run("store n=1 first"), "stored");
        assert_eq!(t.asked(), ["Setup alpha"]);
        // Open for the session, in a new process as well.
        assert_eq!(a.run("lookup n=1"), "first");
        assert!(t.asked().is_empty());
        // The other program learns nothing and gets its own question.
        assert_eq!(b.run("lookup n=1"), "none");
        assert_eq!(b.run("count"), "0");
        assert_eq!(b.run("delete n=1"), "0");
        assert_eq!(b.run("store n=1 second"), "stored");
        assert_eq!(t.asked(), ["New beta"]);
        assert_eq!(
            (a.run("lookup n=1"), b.run("lookup n=1")),
            ("first".into(), "second".into())
        );
        // A locked screen closes both. Opening one leaves the other shut.
        t.core.lock();
        assert_eq!(a.run("lookup n=1"), "first");
        assert_eq!(t.asked(), ["Unlock alpha"]);
        answer("no");
        assert_eq!(b.run("lookup n=1"), "refused");
        assert_eq!(t.asked(), ["Unlock beta"]);
        // It must not replace a key it was not allowed to see, and it does
        // not get to ask again right away.
        answer(&format!("{PW} password"));
        assert_eq!(b.run("store n=1 instead"), "refused");
        assert!(t.asked().is_empty());
        // After a restart everything is still there.
        let t = t.restart();
        assert_eq!(b.run("lookup n=1"), "second");
        assert_eq!(a.run("store n=1 third"), "stored");
        assert_eq!(
            (a.run("lookup n=1"), a.run("count")),
            ("third".into(), "1".into())
        );
        assert_eq!(t.asked(), ["Unlock beta", "Unlock alpha"]);
        // What a program overwrites or deletes can be brought back.
        assert_eq!(a.run("delete n=1"), "1");
        assert_eq!(a.run("lookup n=1"), "none");
        let g = t.store.guard().unwrap();
        let (v, _) = t.store.unlock(&g, &Secret::from(PW)).unwrap();
        let app = v.apps.iter().find(|x| x.name == "alpha").unwrap();
        let old = t.store.app_box(&g, app).unwrap().old;
        assert_eq!(old.len(), 2);
        access::restore(&t.store, &g, &v, &app.id, 0).unwrap();
        drop(g);
        assert_eq!(a.run("lookup n=1"), "first");
        // Another file at the same place is not the same program.
        let mut raw = std::fs::read(&a.0).unwrap();
        raw.push(0);
        std::fs::remove_file(&a.0).unwrap();
        std::fs::write(&a.0, raw).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&a.0, PermissionsExt::from_mode(0o755)).unwrap();
        t.asked();
        assert_eq!(a.run("lookup n=1"), "first");
        assert_eq!(t.asked(), ["Changed alpha"]);
    }
    #[test]
    #[ignore = "run through dev/kryorbit/isolated.sh --no-keyring"]
    fn only_the_portal_may_name_an_application() {
        use std::{io::Read, os::unix::net::UnixStream};
        let t = Bench::new();
        answer(&format!("{PW} password"));
        let (a, mut b) = UnixStream::pair().unwrap();
        let fd = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(a));
        let code = zbus::block_on(async {
            let c = Connection::session().await.unwrap();
            let portal = Proxy::new(
                &c,
                crate::source::BUS,
                PORTAL,
                "org.freedesktop.impl.portal.Secret",
            )
            .await
            .unwrap();
            let me = c.unique_name().unwrap().trim_start_matches(':');
            let at = format!(
                "/org/freedesktop/portal/desktop/request/{}/t",
                me.replace('.', "_")
            );
            let options = HashMap::<String, Variant<'_>>::new();
            let body = (path(&at).unwrap(), "org.example.App", fd, options);
            let answer: (u32, HashMap<String, OwnedVariant>) =
                portal.call("RetrieveSecret", &body).await.unwrap();
            answer.0
        });
        assert_eq!(code, 2);
        assert!(t.asked().is_empty());
        // Closed without a value.
        assert_eq!(b.read(&mut [0; 1]).unwrap(), 0);
    }
    #[test]
    #[ignore = "run through dev/kryorbit/isolated.sh --no-keyring"]
    fn collected_keys_are_shared_one_by_one() {
        let t = Bench::new();
        let pw = Secret::from(PW);
        let mut v = Vault::default();
        for (name, value) in [("Mail", "mail-key"), ("Bank", "bank-key")] {
            v.entries.push(vault::tests::entry(
                name,
                &[("app", name)],
                value.as_bytes(),
            ));
        }
        let key = {
            let g = t.store.guard().unwrap();
            t.store.create(&g, &v, &pw).unwrap()
        };
        let (a, b) = (t.program("alpha"), t.program("beta"));
        answer(&format!("{PW} password share"));
        assert_eq!(a.run("lookup app=Mail"), "mail-key");
        assert_eq!(t.asked(), ["New alpha"]);
        // Allowed to use Kryorbit is not allowed to use every key.
        answer("no");
        assert_eq!(a.run("lookup app=Bank"), "refused");
        assert_eq!(t.asked(), ["Share alpha"]);
        // Declined for good: it makes its own and never gets the other.
        answer(&format!("{PW} password new"));
        assert_eq!(b.run("lookup app=Mail"), "refused");
        assert_eq!(b.run("lookup app=Mail"), "none");
        assert_eq!(b.run("store app=Mail own"), "stored");
        assert_eq!(b.run("lookup app=Mail"), "own");
        assert_eq!(a.run("lookup app=Mail"), "mail-key");
        // Overwriting reaches only the copy.
        assert_eq!(a.run("store app=Mail changed"), "stored");
        let g = t.store.guard().unwrap();
        let v = t.store.load(&g, &key).unwrap();
        assert!(v.entries[0].value.ct_eq(b"mail-key"));
        assert_eq!(v.apps.len(), 2);
    }
    #[test]
    #[ignore = "run through dev/kryorbit/isolated.sh --no-keyring, uses systemd-creds"]
    fn permanent_permission_never_asks() {
        let t = Bench::new();
        let g = t.store.guard().unwrap();
        let mut v = Vault::default();
        let key = t.store.create(&g, &v, &Secret::from(PW)).unwrap();
        v.entries
            .push(vault::tests::entry("K", &[("n", "1")], b"kept"));
        let ids = [v.entries[0].id.clone()];
        // Only programs of the system may have it, so the identity of this
        // copy is made one for the test.
        let a = t.program("alpha");
        let identity = Identity::of_path(a.0.to_str().unwrap()).unwrap();
        assert!(access::add(
            &t.store,
            &g,
            &mut v,
            &key,
            "A",
            identity.clone(),
            Policy::Always
        )
        .is_err());
        let system = Identity::System("/usr/bin/true".into());
        let app = access::add(&t.store, &g, &mut v, &key, "A", system, Policy::Always).unwrap();
        access::share(&t.store, &g, &v, &app, &ids).unwrap();
        v.apps[0].identity = identity;
        t.store.save(&g, &v, &key).unwrap();
        drop(g);
        assert_eq!(a.run("lookup n=1"), "kept");
        t.core.lock();
        assert_eq!(a.run("store n=2 more"), "stored");
        let t = t.restart();
        assert_eq!(a.run("lookup n=2"), "more");
        assert!(t.asked().is_empty());
        // Every other program still has to ask.
        answer("no");
        assert_eq!(t.program("beta").run("lookup n=1"), "refused");
        assert_eq!(t.asked(), ["New beta"]);
        // Taking it back counts at once, even for the running service.
        let g = t.store.guard().unwrap();
        access::set_policy(&t.store, &g, &mut v, &key, &app, Policy::Password).unwrap();
        drop(g);
        assert_eq!(a.run("lookup n=1"), "refused");
        assert_eq!(t.asked(), ["Unlock alpha"]);
    }
}
