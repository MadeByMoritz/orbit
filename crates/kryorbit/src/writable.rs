// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Opt-in session service. No takeover of an existing bus owner.
use crate::{
    launch::Program,
    provider::Metadata,
    vault::{self, Entry, Error, Store, Vault},
};
use orbit_auth::Secret;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    os::unix::fs::MetadataExt,
    sync::{Arc, Mutex},
};
use zbus::{
    fdo, message::Header, Connection, OwnedObjectPath as Path, OwnedVariant, Proxy, Variant,
};
const BUS: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const COL: &str = "/org/freedesktop/secrets/collection/kryorbit";
const SESSION: &str = "/org/freedesktop/secrets/session/kryorbit";
type Attr = HashMap<String, String>;
type Payload = (Path, Vec<u8>, Vec<u8>, String);
type Shared = Arc<Mutex<Option<Data>>>;
struct Data {
    screen: Option<crate::screen::Lease>,
    store: Arc<Store>,
    password: Secret,
    vault: Vault,
    apps: Vec<(Program, File)>,
    portals: HashSet<String>,
    sessions: HashSet<(String, usize)>,
    // Never reuse a deleted path within a session.
    slots: Vec<Option<usize>>,
    #[cfg(test)]
    reads: usize,
}
fn deny() -> fdo::Error {
    fdo::Error::AccessDenied("Kryorbit".into())
}
fn path(s: &str) -> fdo::Result<Path> {
    Path::try_from(s).map_err(|_| deny())
}
fn key(i: usize) -> fdo::Result<Path> {
    path(&format!("{COL}/k{i}"))
}
fn index(h: &Header<'_>) -> fdo::Result<usize> {
    let p = h.path().ok_or_else(deny)?;
    let id = p
        .as_str()
        .strip_prefix(&format!("{COL}/k"))
        .ok_or_else(deny)?
        .parse()
        .map_err(|_| deny())?;
    if key(id)?.as_str() != p.as_str() {
        return Err(deny());
    }
    Ok(id)
}
fn label(s: &str) -> fdo::Result<()> {
    if s.trim().is_empty() || s.chars().count() > 256 || s.chars().any(char::is_control) {
        return Err(deny());
    }
    Ok(())
}
fn attrs(a: &Attr) -> fdo::Result<()> {
    if a.len() > 64
        || a.iter()
            .any(|(k, v)| k.is_empty() || k.len() > 256 || v.len() > 2048)
    {
        return Err(deny());
    }
    Ok(())
}
fn payload(p: Payload) -> fdo::Result<(Secret, String)> {
    let (session, params, raw, mime) = p;
    let raw = zeroize::Zeroizing::new(raw);
    if session.as_str() != SESSION
        || !params.is_empty()
        || raw.is_empty()
        || raw.len() > orbit_auth::secret::MAX_SECRET_LEN
        || mime.len() > 256
        || mime.is_empty()
    {
        return Err(deny());
    }
    Ok((Secret::from_bytes(&raw), mime))
}
impl Data {
    fn owned(&self, app: usize, i: usize) -> fdo::Result<usize> {
        let n = self.slots.get(i).copied().flatten().ok_or_else(deny)?;
        let e = self.vault.entries.get(n).ok_or_else(deny)?;
        if e.service.is_none()
            || e.automatic.is_some()
            || e.program.as_ref() != Some(&self.apps[app].0)
        {
            return Err(deny());
        }
        Ok(n)
    }
    fn find(&self, app: usize, a: &Attr) -> fdo::Result<Vec<Path>> {
        (0..self.slots.len())
            .filter(|&i| {
                self.owned(app, i).is_ok_and(|n| {
                    self.vault.entries[n]
                        .service
                        .as_ref()
                        .is_some_and(|m| a.iter().all(|(k, v)| m.attrs.get(k) == Some(v)))
                })
            })
            .map(key)
            .collect()
    }
    fn get(&mut self, app: usize, i: usize) -> fdo::Result<Payload> {
        let e = &self.vault.entries[self.owned(app, i)?];
        #[cfg(test)]
        {
            self.reads += 1;
        }
        Ok((
            path(SESSION)?,
            vec![],
            e.value.expose().to_vec(),
            e.service.as_ref().ok_or_else(deny)?.mime.clone(),
        ))
    }
    fn create(
        &mut self,
        app: usize,
        name: String,
        a: Attr,
        p: Payload,
        replace: bool,
    ) -> fdo::Result<(Path, Path)> {
        label(&name)?;
        attrs(&a)?;
        let (value, mime) = payload(p)?;
        let old = (0..self.slots.len()).find_map(|i| {
            let n = self.owned(app, i).ok()?;
            self.vault.entries[n]
                .service
                .as_ref()
                .filter(|m| m.attrs == a)
                .map(|_| (i, n))
        });
        let entry = Entry {
            name,
            value,
            program: Some(self.apps[app].0.clone()),
            service: Some(Metadata {
                portal: None,
                attrs: a,
                mime,
            }),
            automatic: None,
        };
        let id = if let Some((i, n)) = old.filter(|_| replace) {
            self.vault.entries[n] = entry;
            i
        } else {
            if self.vault.entries.len() >= vault::MAX || self.slots.len() >= 4096 {
                return Err(deny());
            }
            self.slots.push(Some(self.vault.entries.len()));
            self.vault.entries.push(entry);
            self.slots.len() - 1
        };
        Ok((key(id)?, path("/")?))
    }
}
struct Caller {
    sender: String,
    exe: std::fs::Metadata,
}
async fn caller(c: &Connection, h: &Header<'_>) -> fdo::Result<Caller> {
    let sender = h.sender().ok_or_else(deny)?.to_string();
    let bus = Proxy::new(
        c,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .map_err(|_| deny())?;
    let pid: u32 = bus
        .call("GetConnectionUnixProcessID", &(sender.as_str(),))
        .await
        .map_err(|_| deny())?;
    let exe = std::fs::metadata(format!("/proc/{pid}/exe")).map_err(|_| deny())?;
    let alive: bool = bus
        .call("NameHasOwner", &(sender.as_str(),))
        .await
        .map_err(|_| deny())?;
    if !alive {
        return Err(deny());
    }
    Ok(Caller { sender, exe })
}
impl Caller {
    fn access<T>(
        &self,
        s: &Shared,
        session: bool,
        write: bool,
        f: impl FnOnce(&mut Data, usize) -> fdo::Result<T>,
    ) -> fdo::Result<T> {
        let mut guard = s.lock().map_err(|_| deny())?;
        let d = guard.as_mut().ok_or_else(deny)?;
        if d.screen.is_some() && !crate::screen::active(&d.screen) {
            return Err(deny());
        }
        let app = d
            .apps
            .iter()
            .position(|(_, file)| {
                file.metadata().is_ok_and(|m| {
                    m.dev() == self.exe.dev()
                        && m.ino() == self.exe.ino()
                        && m.ctime() == self.exe.ctime()
                        && m.ctime_nsec() == self.exe.ctime_nsec()
                })
            })
            .ok_or_else(deny)?;
        if session && !d.sessions.contains(&(self.sender.clone(), app)) {
            return Err(deny());
        }
        let result = f(d, app)?;
        // A failed commit invalidates the session. Never serve a speculative value.
        if write && d.store.save(&d.vault, &d.password, false).is_err() {
            *guard = None;
            return Err(deny());
        }
        Ok(result)
    }
}
pub fn valid_id(s: &str) -> bool {
    s.len() <= 200
        && s.split('.').count() >= 3
        && s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
}
struct Portal(Shared);
impl Portal {
    fn retrieve(&self, id: &str) -> fdo::Result<Secret> {
        let mut guard = self.0.lock().map_err(|_| deny())?;
        let d = guard.as_mut().ok_or_else(deny)?;
        if d.screen.is_some() && !crate::screen::active(&d.screen) {
            return Err(deny());
        }
        if !d.portals.contains(id) {
            return Err(deny());
        }
        let mut matches = d
            .vault
            .entries
            .iter()
            .filter(|e| e.service.as_ref().and_then(|m| m.portal.as_deref()) == Some(id));
        if let Some(e) = matches.next() {
            if e.program.is_some() || e.automatic.is_some() || matches.next().is_some() {
                return Err(deny());
            }
            return Ok(Secret::from_bytes(e.value.expose()));
        }
        if d.vault.entries.len() >= vault::MAX {
            return Err(deny());
        }
        let random = vault::random::<32>().map_err(|_| deny())?;
        d.slots.push(Some(d.vault.entries.len()));
        d.vault.entries.push(Entry {
            name: format!("Portal · {id}"),
            program: None,
            automatic: None,
            value: Secret::from_bytes(&random[..]),
            service: Some(Metadata {
                portal: Some(id.into()),
                attrs: Attr::new(),
                mime: "application/octet-stream".into(),
            }),
        });
        if d.store.save(&d.vault, &d.password, false).is_err() {
            *guard = None;
            return Err(deny());
        }
        Ok(Secret::from_bytes(&random[..]))
    }
}
#[zbus::interface(name = "org.pinkstaros.Kryorbit.Portal")]
impl Portal {
    async fn deliver(
        &self,
        id: &str,
        fd: zbus::OwnedFd,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<()> {
        use std::io::Write;
        let who = caller(c, &h).await?;
        let bus = Proxy::new(
            c,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        .map_err(|_| deny())?;
        let owner: String = bus
            .call(
                "GetNameOwner",
                &("org.freedesktop.impl.portal.desktop.pinkstaros",),
            )
            .await
            .map_err(|_| deny())?;
        let exe = std::fs::metadata("/usr/libexec/orbit-portal").map_err(|_| deny())?;
        if who.sender != owner
            || exe.dev() != who.exe.dev()
            || exe.ino() != who.exe.ino()
            || exe.uid() != 0
            || exe.mode() & 0o022 != 0
        {
            return Err(deny());
        }
        let fd: std::os::fd::OwnedFd = fd.into();
        let mut file = File::from(fd);
        use std::os::unix::fs::FileTypeExt;
        let kind = file.metadata().map_err(|_| deny())?.file_type();
        if !kind.is_fifo() && !kind.is_socket() {
            return Err(deny());
        }
        file.write_all(self.retrieve(id)?.expose())
            .map_err(|_| deny())
    }
}
struct Service(Shared);
struct Collection(Shared);
struct Item(Shared);
struct Session(Shared);
#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    #[zbus(property)]
    fn collections(&self) -> fdo::Result<Vec<Path>> {
        Ok(vec![path(COL)?])
    }
    fn read_alias(&self, alias: &str) -> fdo::Result<Path> {
        path(if matches!(alias, "login" | "default") {
            COL
        } else {
            "/"
        })
    }
    async fn open_session(
        &self,
        algorithm: &str,
        _input: OwnedVariant,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(OwnedVariant, Path)> {
        if algorithm != "plain" {
            return Err(fdo::Error::NotSupported("Unsupported session type".into()));
        }
        let who = caller(c, &h).await?;
        who.access(&self.0, false, false, |d, a| {
            if d.sessions.len() >= 1024 {
                return Err(deny());
            }
            d.sessions.insert((who.sender.clone(), a));
            Ok((
                OwnedVariant::try_from(Variant::from("")).map_err(|_| deny())?,
                path(SESSION)?,
            ))
        })
    }
    async fn search_items(
        &self,
        attributes: Attr,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Vec<Path>, Vec<Path>)> {
        caller(c, &h).await?.access(&self.0, false, false, |d, a| {
            Ok((d.find(a, &attributes)?, vec![]))
        })
    }
    async fn get_secrets(
        &self,
        items: Vec<Path>,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<HashMap<Path, Payload>> {
        if session.as_str() != SESSION || items.len() > vault::MAX {
            return Err(deny());
        }
        caller(c, &h).await?.access(&self.0, true, false, |d, a| {
            let mut result = HashMap::new();
            for i in 0..d.slots.len() {
                let p = key(i)?;
                if items.contains(&p) {
                    result.insert(p, d.get(a, i)?);
                }
            }
            Ok(result)
        })
    }
    async fn unlock(
        &self,
        objects: Vec<Path>,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Vec<Path>, Path)> {
        caller(c, &h).await?.access(&self.0, false, false, |d, a| {
            let owned = d.find(a, &Attr::new())?;
            Ok((
                objects
                    .into_iter()
                    .filter(|p| p.as_str() == COL || owned.contains(p))
                    .collect(),
                path("/")?,
            ))
        })
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn label(&self) -> &str {
        "Kryorbit"
    }
    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn created(&self) -> u64 {
        0
    }
    #[zbus(property)]
    fn modified(&self) -> u64 {
        0
    }
    #[zbus(property)]
    async fn items(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> fdo::Result<Vec<Path>> {
        self.search_items(Attr::new(), c, h.ok_or_else(deny)?).await
    }
    async fn search_items(
        &self,
        attributes: Attr,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<Vec<Path>> {
        caller(c, &h)
            .await?
            .access(&self.0, false, false, |d, a| d.find(a, &attributes))
    }
    async fn create_item(
        &self,
        mut properties: HashMap<String, OwnedVariant>,
        secret: Payload,
        replace: bool,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Path, Path)> {
        let name = String::try_from(
            properties
                .remove("org.freedesktop.Secret.Item.Label")
                .ok_or_else(deny)?,
        )
        .map_err(|_| deny())?;
        let attributes = Attr::try_from(
            properties
                .remove("org.freedesktop.Secret.Item.Attributes")
                .ok_or_else(deny)?,
        )
        .map_err(|_| deny())?;
        caller(c, &h).await?.access(&self.0, true, true, |d, a| {
            d.create(a, name, attributes, secret, replace)
        })
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    #[zbus(property)]
    fn locked(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn created(&self) -> u64 {
        0
    }
    #[zbus(property)]
    fn modified(&self) -> u64 {
        0
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn label(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> fdo::Result<String> {
        let h = h.ok_or_else(deny)?;
        let i = index(&h)?;
        caller(c, &h).await?.access(&self.0, false, false, |d, a| {
            Ok(d.vault.entries[d.owned(a, i)?].name.clone())
        })
    }
    #[zbus(property(emits_changed_signal = "false"))]
    async fn attributes(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> fdo::Result<Attr> {
        let h = h.ok_or_else(deny)?;
        let i = index(&h)?;
        caller(c, &h).await?.access(&self.0, false, false, |d, a| {
            Ok(d.vault.entries[d.owned(a, i)?]
                .service
                .as_ref()
                .ok_or_else(deny)?
                .attrs
                .clone())
        })
    }
    #[zbus(property)]
    async fn set_label(
        &mut self,
        value: String,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> fdo::Result<()> {
        label(&value)?;
        let h = h.ok_or_else(deny)?;
        let i = index(&h)?;
        caller(c, &h).await?.access(&self.0, false, true, |d, a| {
            let n = d.owned(a, i)?;
            d.vault.entries[n].name = value;
            Ok(())
        })
    }
    #[zbus(property)]
    async fn set_attributes(
        &mut self,
        value: Attr,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Option<Header<'_>>,
    ) -> fdo::Result<()> {
        attrs(&value)?;
        let h = h.ok_or_else(deny)?;
        let i = index(&h)?;
        caller(c, &h).await?.access(&self.0, false, true, |d, a| {
            let n = d.owned(a, i)?;
            d.vault.entries[n].service.as_mut().ok_or_else(deny)?.attrs = value;
            Ok(())
        })
    }
    async fn get_secret(
        &self,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<Payload> {
        if session.as_str() != SESSION {
            return Err(deny());
        }
        let i = index(&h)?;
        caller(c, &h)
            .await?
            .access(&self.0, true, false, |d, a| d.get(a, i))
    }
    async fn set_secret(
        &self,
        secret: Payload,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<()> {
        let i = index(&h)?;
        let (value, mime) = payload(secret)?;
        caller(c, &h).await?.access(&self.0, true, true, |d, a| {
            let n = d.owned(a, i)?;
            let e = &mut d.vault.entries[n];
            e.service.as_mut().ok_or_else(deny)?.mime = mime;
            e.value = value;
            Ok(())
        })
    }
    async fn delete(
        &self,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<Path> {
        let i = index(&h)?;
        caller(c, &h).await?.access(&self.0, false, true, |d, a| {
            let n = d.owned(a, i)?;
            d.vault.entries.remove(n);
            d.slots[i] = None;
            for id in d.slots.iter_mut().flatten() {
                if *id > n {
                    *id -= 1
                }
            }
            path("/")
        })
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Session")]
impl Session {
    fn close(&self, #[zbus(header)] h: Header<'_>) -> fdo::Result<()> {
        let sender = h.sender().ok_or_else(deny)?.as_str();
        if let Some(d) = self.0.lock().map_err(|_| deny())?.as_mut() {
            d.sessions.retain(|(name, _)| name != sender);
        }
        Ok(())
    }
}
pub struct Running {
    data: Shared,
    _connection: Connection,
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut g) = self.data.lock() {
            *g = None;
        }
    }
}
impl Running {
    pub fn start(
        store: Arc<Store>,
        password: Secret,
        vault: Vault,
        paths: &str,
        screen: Option<crate::screen::Lease>,
    ) -> vault::Result<Self> {
        let portals = paths
            .split(':')
            .filter_map(|s| s.strip_prefix("portal="))
            .map(str::to_owned)
            .collect::<HashSet<_>>();
        let apps = paths
            .split(':')
            .filter(|s| !s.starts_with("portal="))
            .map(Program::inspect)
            .collect::<vault::Result<Vec<_>>>()?;
        if (apps.is_empty() && portals.is_empty())
            || portals.iter().any(|id| !valid_id(id))
            || apps.len() + portals.len() > 16
            || apps.iter().any(|(p, _)| {
                vault.entries.iter().any(|e| {
                    e.program.as_ref().is_some_and(|old| {
                        old.path == p.path && (old != p || e.automatic.is_some())
                    })
                })
            })
        {
            return Err(Error::Changed);
        }
        let slots = (0..vault.entries.len()).map(Some).collect();
        let data = Arc::new(Mutex::new(Some(Data {
            screen,
            store,
            password,
            vault,
            apps,
            portals,
            sessions: HashSet::new(),
            #[cfg(test)]
            reads: 0,
            slots,
        })));
        Self::bind(data, zbus::conn::Builder::session())
    }
    fn bind(data: Shared, b: zbus::conn::Builder<'_>) -> vault::Result<Self> {
        let connection = zbus::block_on(
            b.serve_at(ROOT, Service(data.clone()))
                .serve_at(ROOT, Portal(data.clone()))
                .serve_at(COL, Collection(data.clone()))
                .serve_at(
                    "/org/freedesktop/secrets/aliases/default",
                    Collection(data.clone()),
                )
                .serve_at_fallback(COL, Item(data.clone()))
                .serve_at(SESSION, Session(data.clone()))
                .build(),
        )
        .map_err(|_| Error::Storage)?;
        zbus::block_on(
            connection.request_name_with_flags(BUS, fdo::RequestNameFlags::DO_NOT_QUEUE),
        )
        .map_err(|_| Error::Storage)?;
        Ok(Self {
            data,
            _connection: connection,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires Chrome and a disposable profile"]
    fn writable_chrome_fixture() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path().join("vault")).unwrap());
        let pw = || Secret::from("a temporary fixture");
        store.save(&Vault::default(), &pw(), true).unwrap();
        let mut previous = None::<Secret>;
        for _ in 0..2 {
            let (_bus, address) = crate::provider::Bus::start().unwrap();
            let chrome = "/opt/google/chrome/chrome";
            let vault = store.load(&pw()).unwrap();
            let slots = (0..vault.entries.len()).map(Some).collect();
            let data = Arc::new(Mutex::new(Some(Data {
                screen: None,
                store: store.clone(),
                password: pw(),
                vault,
                apps: vec![Program::inspect(chrome).unwrap()],
                portals: HashSet::new(),
                sessions: HashSet::new(),
                #[cfg(test)]
                reads: 0,
                slots,
            })));
            let _server =
                Running::bind(data.clone(), zbus::conn::Builder::address(address.as_str()))
                    .unwrap();
            let mut cmd = std::process::Command::new(chrome);
            cmd.env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", tmp.path())
                .env("XDG_RUNTIME_DIR", tmp.path())
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .arg(format!(
                    "--user-data-dir={}",
                    tmp.path().join("profile").display()
                ))
                .args([
                    "--password-store=gnome-libsecret",
                    "--no-first-run",
                    "--disable-sync",
                    "--disable-background-networking",
                    "--disable-component-update",
                    "--headless",
                    "--dump-dom",
                    "about:blank",
                ])
                .stdout(std::process::Stdio::null());
            assert!(cmd.status().unwrap().success());
            let reads = data.lock().unwrap().as_ref().unwrap().reads;
            let mut saved = store.load(&pw()).unwrap();
            assert_eq!(saved.entries.len(), 1);
            let e = saved.entries.remove(0);
            crate::provider::validate(chrome, e.service.as_ref()).unwrap();
            if let Some(old) = previous {
                assert!(reads > 0);
                assert!(old.ct_eq(e.value.expose()));
            }
            previous = Some(e.value);
        }
    }
    #[test]
    #[ignore = "uses a private D-Bus daemon and temporary vault"]
    fn writes() {
        let (_bus, addr) = crate::provider::Bus::start().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path().join("vault")).unwrap());
        let pw = || Secret::from("a temporary fixture");
        let vault = Vault::default();
        store.save(&vault, &pw(), true).unwrap();
        let app = Program::inspect("/usr/bin/true").unwrap().0;
        let file = File::open("/proc/self/exe").unwrap();
        let data = Arc::new(Mutex::new(Some(Data {
            screen: None,
            store: store.clone(),
            password: pw(),
            vault,
            portals: HashSet::new(),
            apps: vec![(app, file)],
            sessions: HashSet::new(),
            reads: 0,
            slots: vec![],
        })));
        let _server =
            Running::bind(data.clone(), zbus::conn::Builder::address(addr.as_str())).unwrap();
        assert!(Running::bind(data.clone(), zbus::conn::Builder::address(addr.as_str())).is_err());
        zbus::block_on(async {
            let c = zbus::conn::Builder::address(addr.as_str())
                .build()
                .await
                .unwrap();
            let svc = Proxy::new(&c, BUS, ROOT, "org.freedesktop.Secret.Service")
                .await
                .unwrap();
            let (_, session): (OwnedVariant, Path) = svc
                .call("OpenSession", &("plain", Variant::from("")))
                .await
                .unwrap();
            let collection = Proxy::new(&c, BUS, COL, "org.freedesktop.Secret.Collection")
                .await
                .unwrap();
            let a = Attr::from([("app".into(), "demo".into())]);
            let props = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Variant::from("test")),
                (
                    "org.freedesktop.Secret.Item.Attributes",
                    Variant::from(a.clone()),
                ),
            ]);
            let secret = |b: &[u8]| {
                (
                    session.clone(),
                    Vec::<u8>::new(),
                    b.to_vec(),
                    "application/octet-stream",
                )
            };
            let (id, _): (Path, Path) = collection
                .call("CreateItem", &(&props, secret(b"first"), true))
                .await
                .unwrap();
            let (same, _): (Path, Path) = collection
                .call("CreateItem", &(&props, secret(b"second"), true))
                .await
                .unwrap();
            assert_eq!(id, same);
            let item = Proxy::new(&c, BUS, id.clone(), "org.freedesktop.Secret.Item")
                .await
                .unwrap();
            assert_eq!(item.get_property::<String>("Label").await.unwrap(), "test");
            let (found, _): (Vec<Path>, Vec<Path>) = svc.call("SearchItems", &(a,)).await.unwrap();
            assert_eq!(found, vec![id.clone()]);
            item.set_property("Label", "renamed").await.unwrap();
            item.set_property("Attributes", Attr::from([("app".into(), "demo2".into())]))
                .await
                .unwrap();
            let _: () = item
                .call("SetSecret", &(secret(b"third\0value"),))
                .await
                .unwrap();
            let result: Payload = item.call("GetSecret", &(session.clone(),)).await.unwrap();
            assert!(result.2 == b"third\0value");
            let saved = store.load(&pw()).unwrap();
            assert_eq!(saved.entries.len(), 1);
            assert_eq!(saved.entries[0].name, "renamed");
            assert_eq!(
                saved.entries[0].service.as_ref().unwrap().attrs["app"],
                "demo2"
            );
            let other_exe = Caller {
                sender: "other".into(),
                exe: std::fs::metadata("/usr/bin/false").unwrap(),
            };
            assert!(other_exe
                .access(&data, false, false, |d, a| d.get(a, 0))
                .is_err());
            assert!(saved.entries[0].value.ct_eq(b"third\0value"));
            let other = zbus::conn::Builder::address(addr.as_str())
                .build()
                .await
                .unwrap();
            let wrong = Proxy::new(&other, BUS, id, "org.freedesktop.Secret.Item")
                .await
                .unwrap();
            let err: zbus::Result<()> = wrong.call("SetSecret", &(secret(b"wrong"),)).await;
            assert!(err.is_err());
            let deleted: Path = item.call("Delete", &()).await.unwrap();
            assert_eq!(deleted.as_str(), "/");
            assert!(store.load(&pw()).unwrap().entries.is_empty());
            let stale: zbus::Result<Payload> = item.call("GetSecret", &(session,)).await;
            assert!(stale.is_err());
            let portal = Portal(data.clone());
            assert!(portal.retrieve("org.example.other").is_err());
            data.lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .portals
                .insert("org.example.test".into());
            let original = portal.retrieve("org.example.test").unwrap();
            assert!(portal
                .retrieve("org.example.test")
                .unwrap()
                .ct_eq(original.expose()));
            assert!(store.load(&pw()).unwrap().entries[0]
                .value
                .ct_eq(original.expose()));
            data.lock().unwrap().as_mut().unwrap().screen =
                Some(Arc::new(std::sync::atomic::AtomicBool::new(false)));
            assert!(portal.retrieve("org.example.test").is_err());
        });
    }
}
