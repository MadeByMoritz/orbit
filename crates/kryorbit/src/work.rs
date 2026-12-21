// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! What the window does with the vault, one step at a time and away from the
//! thread that draws. Each step starts from the files as they are, because
//! the service and its dialogs change them too.
use crate::{
    access, daemon, grant,
    identity::Identity,
    known::{self, Shown, KNOWN},
    launch::Program,
    migrate::{self, Report},
    source::{self, Source},
    vault::{self, Entry, Error, Guard, Key, Policy, Result, Store, Vault, MAX_VALUE},
};
use orbit_auth::Secret;
use std::{path::Path, sync::Arc, time::SystemTime};
use zeroize::Zeroizing;

/// A key without its value.
pub struct KeyView {
    pub id: String,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub origin: String,
    pub created: u64,
    pub modified: u64,
    pub program: String,
    pub automatic: bool,
    /// Old launch permissions with their own copy of the service key.
    pub service: bool,
    /// Applications that have a copy, by name.
    pub shared: Vec<String>,
    /// Programs it is known to belong to.
    pub belongs: Vec<&'static str>,
}
pub struct AppView {
    pub id: String,
    pub shown: Shown,
    pub identity: Identity,
    pub policy: Policy,
    pub items: Vec<(String, u64)>,
    pub old: Vec<(String, u64)>,
    pub broken: bool,
}
/// Everything the pages show.
#[derive(Default)]
pub struct Model {
    pub two: bool,
    pub keys: Vec<KeyView>,
    pub apps: Vec<AppView>,
    pub report: Option<Report>,
    /// The state of the files this shows.
    pub stamp: Option<(u64, SystemTime)>,
}
/// An application of the table that has keys but no permission yet.
pub struct Suggestion {
    pub known: usize,
    pub keys: usize,
}
impl Model {
    fn of(store: &Store, g: &Guard, v: &Vault) -> Self {
        let mut apps = vec![];
        let mut copies: Vec<(String, String)> = vec![];
        for a in &v.apps {
            let b = store.app_box(g, a);
            let broken = b.is_err();
            let b = b.unwrap_or_default();
            let mut shown = known::describe(&a.identity);
            shown.name.clone_from(&a.name);
            let view = |e: &Entry, at| (e.name.clone(), at);
            copies.extend(b.items.iter().map(|e| (e.id.clone(), a.name.clone())));
            apps.push(AppView {
                id: a.id.clone(),
                shown,
                identity: a.identity.clone(),
                policy: a.policy,
                items: b
                    .items
                    .iter()
                    .map(|e| view(e, e.service.as_ref().map_or(0, |m| m.modified)))
                    .collect(),
                old: b.old.iter().map(|o| view(&o.entry, o.at)).collect(),
                broken,
            });
        }
        let keys = v.entries.iter().map(|e| {
            let m = e.service.clone().unwrap_or_default();
            let mut attrs: Vec<_> = m.attrs.into_iter().collect();
            attrs.sort();
            KeyView {
                id: e.id.clone(),
                name: e.name.clone(),
                attrs,
                origin: m.origin,
                created: m.created,
                modified: m.modified,
                program: e
                    .program
                    .as_ref()
                    .map(|p| p.path.clone())
                    .unwrap_or_default(),
                automatic: e.automatic.is_some(),
                service: e.service.is_some(),
                shared: copies
                    .iter()
                    .filter(|(id, _)| *id == e.id)
                    .map(|(_, name)| name.clone())
                    .collect(),
                belongs: KNOWN.iter().filter(|k| k.owns(e)).map(|k| k.name).collect(),
            }
        });
        Self {
            two: v.two(),
            keys: keys.collect(),
            apps,
            report: v.report.clone(),
            stamp: store.stamp(),
        }
    }
    pub fn suggestions(&self) -> Vec<Suggestion> {
        let list = KNOWN.iter().enumerate().filter(|(_, k)| k.installed());
        list.filter_map(|(known, k)| {
            let keys = self
                .keys
                .iter()
                .filter(|e| e.belongs.contains(&k.name))
                .count();
            let has = self
                .apps
                .iter()
                .any(|a| a.identity.path() == Some(Path::new(k.path)));
            (keys > 0 && !has).then_some(Suggestion { known, keys })
        })
        .collect()
    }
}
pub struct RingView {
    pub name: String,
    pub locked: bool,
    pub keys: usize,
}
/// Where keys live at the moment.
pub struct Situation {
    /// `None` if no other keyring answers.
    pub rings: Option<Vec<RingView>>,
    /// GNOME Keyring is installed but rests while Kryorbit serves programs.
    pub closed: bool,
    pub serving: daemon::Serving,
    pub active: bool,
}

pub enum Job {
    Setup(Secret),
    Unlock(Secret, Secret),
    Reload,
    Save {
        id: Option<String>,
        name: String,
        value: Option<Secret>,
        program: String,
    },
    Share {
        app: String,
        key: String,
    },
    Policy(String, Policy),
    Restore(String, usize),
    /// The seed, the recovery code and a first code.
    Enroll(Secret, Secret, Secret),
    /// What the import page shows. With `true` GNOME Keyring is started.
    Look(bool),
    UnlockRing(usize),
    Import,
    Switch(daemon::Choice),
    Launch(String),
    /// Asks for the master password once more.
    Confirmed(Secret, Critical),
}
#[derive(Clone)]
pub enum Critical {
    Show(String),
    Delete(String),
    Always(String),
    Add(String, Policy),
    Grants(Vec<(usize, Policy)>),
    Remove(String),
    Automatic(String),
    Password(Arc<Secret>),
    DisableTwo,
}
pub enum Done {
    Opened(Arc<Key>, Model),
    Model(Model),
    /// Nothing done, only read again.
    Reloaded(Model),
    Value(Zeroizing<String>),
    Situation(Situation),
    Imported(Model, Report),
    /// How many keys went back to the other keyring.
    Switched(Situation, usize),
    Launched,
}

fn look(open: bool) -> Situation {
    let (serving, there) = (daemon::serving(), source::available());
    let rests = serving == daemon::Serving::Kryorbit && !source::running();
    let closed = there && !open && rests;
    let rings = (there && !closed)
        .then(|| Source::connect().and_then(|s| s.rings()).ok())
        .flatten();
    Situation {
        rings: rings.map(|list| {
            let list = list.iter().filter(|r| !r.volatile);
            list.map(|r| RingView {
                name: r.name.clone(),
                locked: r.locked,
                keys: r.items.len(),
            })
            .collect()
        }),
        closed,
        serving,
        active: daemon::is_active(),
    }
}
fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.chars().count() > 1024 || name.chars().any(char::is_control) {
        return Err(Error::Invalid);
    }
    Ok(())
}
fn entry<'a>(v: &'a mut Vault, id: &str) -> Result<&'a mut Entry> {
    v.entries
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or(Error::Changed)
}
fn drop_grant(store: &Store, e: &mut Entry) -> Result<()> {
    match e.automatic.take() {
        Some(id) => grant::revoke(&store.dir, &id),
        None => Ok(()),
    }
}
/// Text as it is, anything else as hexadecimal digits.
fn readable(s: &Secret) -> Zeroizing<String> {
    let text = s
        .expose_str()
        .filter(|t| !t.chars().any(|c| c.is_control() && c != '\n'));
    let mut out = Zeroizing::new(String::with_capacity(s.len() * 2 + 1));
    match text {
        Some(t) => out.push_str(t),
        None => {
            for b in s.expose() {
                for half in [b >> 4, b & 15] {
                    out.push(char::from_digit(u32::from(half), 16).unwrap_or('?'));
                }
            }
        }
    }
    out
}

/// Runs one step. `key` is the open vault.
pub fn run(store: &Store, key: Option<&Arc<Key>>, job: Job) -> Result<Done> {
    match job {
        Job::Setup(pw) => {
            let g = store.guard()?;
            let v = Vault::default();
            let key = store.create(&g, &v, &pw)?;
            return Ok(Done::Opened(Arc::new(key), Model::of(store, &g, &v)));
        }
        Job::Unlock(pw, code) => {
            let g = store.guard()?;
            let (v, key) = access::authenticate(store, &g, &pw, Some(&code))?;
            return Ok(Done::Opened(Arc::new(key), Model::of(store, &g, &v)));
        }
        Job::Look(open) => return Ok(Done::Situation(look(open))),
        Job::UnlockRing(i) => {
            let source = Source::connect()?;
            let rings = source.rings()?;
            let ring = rings.iter().filter(|r| !r.volatile).nth(i);
            source.unlock(ring.ok_or(Error::Changed)?)?;
            return Ok(Done::Situation(look(true)));
        }
        _ => {}
    }
    let key = key.ok_or(Error::Auth)?;
    match job {
        Job::Import => {
            let source = Source::connect()?;
            let rings = source.rings()?;
            let batch = migrate::read(&source, &rings);
            let report = migrate::commit(store, key, batch, &migrate::keyrings())?;
            let g = store.guard()?;
            let v = store.load(&g, key)?;
            return Ok(Done::Imported(Model::of(store, &g, &v), report));
        }
        Job::Switch(choice) => {
            let n = match choice {
                daemon::Choice::Gnome => put_back(store, key)?,
                daemon::Choice::Kryorbit => 0,
            };
            daemon::switch(choice)?;
            // The service needs a moment to take or give up its place.
            for _ in 0..50 {
                let done = daemon::serving() == daemon::Serving::Kryorbit;
                if done == (choice == daemon::Choice::Kryorbit) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            return Ok(Done::Switched(look(false), n));
        }
        _ => {}
    }
    let g = store.guard()?;
    let mut v = store.load(&g, key)?;
    if matches!(job, Job::Reload) {
        return Ok(Done::Reloaded(Model::of(store, &g, &v)));
    }
    let v = &mut v;
    match job {
        Job::Save {
            id,
            name,
            value,
            program,
        } => {
            check_name(&name)?;
            let program = if program.is_empty() {
                None
            } else {
                Some(Program::inspect(&program)?.0)
            };
            if value.as_ref().is_some_and(|v| v.len() > MAX_VALUE) {
                return Err(Error::Full);
            }
            if let Some(id) = id {
                let e = entry(v, &id)?;
                // An old launch permission has a copy of what changes now.
                drop_grant(store, e)?;
                e.name = name;
                e.program = program;
                if let Some(value) = value {
                    e.value = value;
                    if let Some(m) = &mut e.service {
                        m.modified = vault::now();
                    }
                }
            } else {
                v.entries.push(Entry {
                    id: crate::crypto::id()?,
                    name,
                    value: value.ok_or(Error::Invalid)?,
                    program,
                    service: None,
                    automatic: None,
                });
            }
            store.save(&g, v, key)?;
        }
        Job::Share { app, key: id } => access::share(store, &g, v, &app, &[id])?,
        Job::Policy(app, policy) => {
            if policy == Policy::Always || (policy == Policy::Code && !v.two()) {
                return Err(Error::Invalid);
            }
            access::set_policy(store, &g, v, key, &app, policy)?;
        }
        Job::Restore(app, old) => access::restore(store, &g, v, &app, old)?,
        Job::Enroll(seed, recovery, code) => {
            if v.two() {
                return Err(Error::Changed);
            }
            v.seed = seed;
            v.verify(&code, vault::step()?)?;
            v.recovery = crate::crypto::hash(recovery.expose());
            store.save(&g, v, key)?;
        }
        Job::Launch(id) => {
            let i = v
                .entries
                .iter()
                .position(|e| e.id == id)
                .ok_or(Error::Changed)?;
            let e = v.entries.swap_remove(i);
            drop(g);
            if e.service.is_some() {
                crate::provider::launch(e, false)?;
            } else {
                let p = e.program.as_ref().ok_or(Error::Invalid)?;
                p.launch(Some(&e.value))?;
            }
            return Ok(Done::Launched);
        }
        Job::Confirmed(pw, what) => {
            // Right for the vault as it is now, not only when it was opened.
            store.unlock(&g, &pw)?;
            match what {
                Critical::Show(id) => return Ok(Done::Value(readable(&entry(v, &id)?.value))),
                Critical::Password(new) => {
                    let key = store.rekey(&g, v, &new)?;
                    return Ok(Done::Opened(Arc::new(key), Model::of(store, &g, v)));
                }
                other => critical(store, &g, v, key, other)?,
            }
        }
        _ => {}
    }
    let v = store.load(&g, key)?;
    Ok(Done::Model(Model::of(store, &g, &v)))
}
fn critical(store: &Store, g: &Guard, v: &mut Vault, key: &Key, what: Critical) -> Result<()> {
    match what {
        Critical::Delete(id) => {
            drop_grant(store, entry(v, &id)?)?;
            v.entries.retain(|e| e.id != id);
            store.save(g, v, key)
        }
        Critical::Always(app) => access::set_policy(store, g, v, key, &app, Policy::Always),
        Critical::Add(path, policy) => {
            let identity = Identity::of_path(&path)?;
            if v.apps.iter().any(|a| a.identity == identity) {
                return Err(Error::Invalid);
            }
            let name = known::describe(&identity).name;
            access::add(store, g, v, key, &name, identity, policy).map(|_| ())
        }
        Critical::Grants(list) => {
            for (i, policy) in list {
                let k = KNOWN.get(i).ok_or(Error::Invalid)?;
                let ids: Vec<_> = v
                    .entries
                    .iter()
                    .filter(|e| k.owns(e))
                    .map(|e| e.id.clone())
                    .collect();
                let identity = Identity::of_path(k.path)?;
                let app = access::add(store, g, v, key, k.name, identity, policy)?;
                access::share(store, g, v, &app, &ids)?;
            }
            Ok(())
        }
        Critical::Remove(app) => access::remove(store, g, v, key, &app),
        Critical::Automatic(id) => {
            let e = entry(v, &id)?;
            if e.automatic.is_some() {
                drop_grant(store, e)?;
                return store.save(g, v, key);
            }
            let made = grant::enable(&store.dir, e)?;
            store.save(g, v, key).inspect_err(|_| {
                let _ = grant::revoke(&store.dir, &made);
            })
        }
        Critical::DisableTwo => {
            v.disable();
            // Nothing could open these any more without a second factor.
            for a in &mut v.apps {
                if a.policy == Policy::Code {
                    a.policy = Policy::Password;
                }
            }
            store.save(g, v, key)
        }
        Critical::Show(_) | Critical::Password(_) => Err(Error::Invalid),
    }
}
/// What programs stored here since the import goes along on the way back.
fn put_back(store: &Store, key: &Key) -> Result<usize> {
    let source = Source::connect()?;
    let rings = source.opened()?;
    let g = store.guard()?;
    let v = store.load(&g, key)?;
    let mut boxes = vec![];
    for a in &v.apps {
        boxes.extend(store.app_box(&g, a)?.items);
    }
    let mut n = 0;
    for e in going_back(&v.entries, &boxes) {
        n += usize::from(source.put_back(&rings, e)?);
    }
    Ok(n)
}
/// Everything programs use, and of the collected keys the newest of each kind
/// no program has: keys of withdrawn permissions are only there.
fn going_back<'a>(collected: &'a [Entry], boxes: &'a [Entry]) -> Vec<&'a Entry> {
    let newest = |e: &&Entry| {
        e.service.is_some()
            && !boxes.iter().any(|b| b.attrs() == e.attrs())
            && !collected
                .iter()
                .any(|o| o.attrs() == e.attrs() && o.modified() > e.modified())
    };
    boxes
        .iter()
        .chain(collected.iter().filter(newest))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::vault::tests::store;
    fn model(d: Done) -> Model {
        match d {
            Done::Model(m) | Done::Reloaded(m) | Done::Opened(_, m) => m,
            _ => panic!(),
        }
    }
    #[test]
    fn setup_second_factor_and_new_password() {
        let (_d, s) = store();
        let pw = || Secret::from("fixture master password");
        let Done::Opened(key, m) = run(&s, None, Job::Setup(pw())).unwrap() else {
            panic!()
        };
        assert!(!m.two && m.keys.is_empty());
        assert_eq!(run(&s, None, Job::Setup(pw())).err(), Some(Error::Changed));
        assert_eq!(run(&s, None, Job::Reload).err(), Some(Error::Auth));
        let seed = || Secret::from("12345678901234567890");
        let backup = || Secret::from("backup");
        let wrong = Job::Enroll(seed(), backup(), Secret::from("000"));
        assert_eq!(run(&s, Some(&key), wrong).err(), Some(Error::Code));
        let code = vault::code(&seed(), vault::step().unwrap());
        let job = Job::Enroll(seed(), backup(), Secret::from_bytes(code.expose()));
        assert!(model(run(&s, Some(&key), job).unwrap()).two);
        // Unlocking with the code just used has to wait for the next one,
        // but importing or editing in an open window needs none.
        let again = Job::Unlock(pw(), code);
        assert_eq!(run(&s, None, again).err(), Some(Error::Replay));
        let save = Job::Save {
            id: None,
            name: "One".into(),
            value: Some(Secret::from("value")),
            program: String::new(),
        };
        let m = model(run(&s, Some(&key), save).unwrap());
        let id = m.keys[0].id.clone();
        let show = |pw| Job::Confirmed(pw, Critical::Show(id.clone()));
        let bad = Secret::from("something else entirely");
        assert_eq!(run(&s, Some(&key), show(bad)).err(), Some(Error::Auth));
        let Done::Value(v) = run(&s, Some(&key), show(pw())).unwrap() else {
            panic!()
        };
        assert_eq!(v.as_str(), "value");
        let new = Arc::new(Secret::from("replacement password"));
        let change = Job::Confirmed(pw(), Critical::Password(new));
        let Done::Opened(next, _) = run(&s, Some(&key), change).unwrap() else {
            panic!()
        };
        assert_eq!(run(&s, Some(&key), Job::Reload).err(), Some(Error::Changed));
        assert_eq!(
            model(run(&s, Some(&next), Job::Reload).unwrap()).keys.len(),
            1
        );
        // The recovery code opens it once and ends the second factor.
        let job = Job::Unlock(Secret::from("replacement password"), backup());
        assert!(!model(run(&s, None, job).unwrap()).two);
    }
    #[test]
    fn keys_without_a_program_go_back_too() {
        use crate::vault::tests::entry;
        let at = |name: &str, n: &str, time: u64| {
            let mut e = entry(name, &[("n", n)], name.as_bytes());
            e.service.as_mut().unwrap().modified = time;
            e
        };
        let mut own = entry("own", &[], b"typed in");
        own.service = None;
        let collected = [
            at("old", "1", 1),
            at("new", "1", 2),
            at("taken", "2", 9),
            own,
        ];
        let boxes = [at("used", "2", 3)];
        let names: Vec<_> = going_back(&collected, &boxes)
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["used", "new"]);
    }
    #[test]
    fn values_that_are_not_text_are_shown_as_digits() {
        assert_eq!(readable(&Secret::from("Grüße")).as_str(), "Grüße");
        assert_eq!(
            readable(&Secret::from_bytes(&[0, 255, 16])).as_str(),
            "00ff10"
        );
        assert_eq!(readable(&Secret::from("a\u{7}")).as_str(), "6107");
    }
}
