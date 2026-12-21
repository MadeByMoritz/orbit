// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! One private Secret Service per approved launch. No global name takeover.
use crate::vault::{Entry, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use zbus::{
    fdo, message::Header, Connection, OwnedObjectPath as Path, OwnedVariant, Proxy, Variant,
};
const BUS: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/kryorbit";
const ITEM: &str = "/org/freedesktop/secrets/collection/kryorbit/key";
const SESSION: &str = "/org/freedesktop/secrets/session/kryorbit";
type Attributes = HashMap<String, String>;
type Payload = (Path, Vec<u8>, Vec<u8>, String);
/// How portals name the key they keep for an application.
pub const PORTAL_SCHEMA: &str = "org.freedesktop.portal.Secret";
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Metadata {
    /// Only in vaults before 1.1.8, which kept it apart from the attributes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal: Option<String>,
    pub attrs: Attributes,
    pub mime: String,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub modified: u64,
    /// The keyring it was copied from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin: String,
}
struct State {
    entry: Entry,
    pid: AtomicU32,
    #[cfg(test)]
    reads: AtomicU32,
    sessions: Mutex<std::collections::HashSet<String>>,
}
type Shared = Arc<State>;
struct Service(Shared);
struct Collection(Shared);
struct Item(Shared);
struct Session(Shared);
fn deny() -> fdo::Error {
    fdo::Error::AccessDenied("Kryorbit".into())
}
fn path(s: &str) -> fdo::Result<Path> {
    Path::try_from(s).map_err(|_| deny())
}
impl State {
    fn meta(&self) -> fdo::Result<&Metadata> {
        self.entry.service.as_ref().ok_or_else(deny)
    }
    async fn caller(&self, c: &Connection, h: &Header<'_>) -> fdo::Result<String> {
        let name = h.sender().ok_or_else(deny)?.to_string();
        let proxy = Proxy::new(
            c,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .await
        .map_err(|_| deny())?;
        let pid: u32 = proxy
            .call("GetConnectionUnixProcessID", &(name.as_str(),))
            .await
            .map_err(|_| deny())?;
        if pid == 0 || self.pid.load(Ordering::Acquire) != pid {
            return Err(deny());
        }
        Ok(name)
    }
    fn find(&self, attrs: Attributes) -> fdo::Result<Vec<Path>> {
        let stored = &self.meta()?.attrs;
        if attrs.iter().all(|(k, v)| stored.get(k) == Some(v)) {
            Ok(vec![path(ITEM)?])
        } else {
            Ok(vec![])
        }
    }
    async fn get(&self, session: Path, c: &Connection, h: &Header<'_>) -> fdo::Result<Payload> {
        let sender = self.caller(c, h).await?;
        if session.as_str() != SESSION
            || !self.sessions.lock().map_err(|_| deny())?.contains(&sender)
        {
            return Err(deny());
        }
        #[cfg(test)]
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok((
            session,
            vec![],
            self.entry.value.expose().to_vec(),
            self.meta()?.mime.clone(),
        ))
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    #[zbus(property)]
    fn collections(&self) -> fdo::Result<Vec<Path>> {
        Ok(vec![path(COLLECTION)?])
    }
    fn read_alias(&self, alias: &str) -> fdo::Result<Path> {
        path(if matches!(alias, "default" | "login") {
            COLLECTION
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
        let who = self.0.caller(c, &h).await?;
        if algorithm != "plain" {
            return Err(fdo::Error::NotSupported("Unsupported session type".into()));
        }
        self.0.sessions.lock().map_err(|_| deny())?.insert(who);
        Ok((
            OwnedVariant::try_from(Variant::from("")).map_err(|_| deny())?,
            path(SESSION)?,
        ))
    }
    async fn search_items(
        &self,
        attrs: Attributes,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Vec<Path>, Vec<Path>)> {
        self.0.caller(c, &h).await?;
        Ok((self.0.find(attrs)?, vec![]))
    }
    async fn get_secrets(
        &self,
        items: Vec<Path>,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<HashMap<Path, Payload>> {
        let mut out = HashMap::new();
        if items.iter().any(|i| i.as_str() == ITEM) {
            out.insert(path(ITEM)?, self.0.get(session, c, &h).await?);
        }
        Ok(out)
    }
    async fn unlock(
        &self,
        objects: Vec<Path>,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Vec<Path>, Path)> {
        self.0.caller(c, &h).await?;
        Ok((
            objects
                .into_iter()
                .filter(|o| matches!(o.as_str(), ITEM | COLLECTION))
                .collect(),
            path("/")?,
        ))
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
    fn items(&self) -> fdo::Result<Vec<Path>> {
        Ok(vec![path(ITEM)?])
    }
    async fn search_items(
        &self,
        attrs: Attributes,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<Vec<Path>> {
        self.0.caller(c, &h).await?;
        self.0.find(attrs)
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    #[zbus(property)]
    fn label(&self) -> &str {
        &self.0.entry.name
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
    fn attributes(&self) -> fdo::Result<Attributes> {
        Ok(self.0.meta()?.attrs.clone())
    }
    async fn get_secret(
        &self,
        session: Path,
        #[zbus(connection)] c: &Connection,
        #[zbus(header)] h: Header<'_>,
    ) -> fdo::Result<(Payload,)> {
        Ok((self.0.get(session, c, &h).await?,))
    }
}
#[zbus::interface(name = "org.freedesktop.Secret.Session")]
impl Session {
    fn close(&self, #[zbus(header)] h: Header<'_>) -> fdo::Result<()> {
        self.0
            .sessions
            .lock()
            .map_err(|_| deny())?
            .remove(h.sender().ok_or_else(deny)?.as_str());
        Ok(())
    }
}
async fn serve(address: &str, state: Shared) -> zbus::Result<Connection> {
    zbus::conn::Builder::address(address)
        .serve_at(ROOT, Service(state.clone()))
        .serve_at(COLLECTION, Collection(state.clone()))
        .serve_at(
            "/org/freedesktop/secrets/aliases/default",
            Collection(state.clone()),
        )
        .serve_at(ITEM, Item(state.clone()))
        .serve_at(SESSION, Session(state))
        .name(BUS)
        .build()
        .await
}

use std::{
    io::{BufRead, BufReader},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
};
pub(crate) struct Bus(Child, tempfile::TempDir);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Bus {
    pub(crate) fn start() -> Result<(Self, String)> {
        let dir = tempfile::Builder::new()
            .prefix("kryorbit-")
            .tempdir_in("/tmp")?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let conf = dir.path().join("bus.conf");
        std::fs::write(
            &conf,
            format!(
                r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><auth>EXTERNAL</auth>
 <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="org.freedesktop.secrets"/>
 <deny send_interface="org.freedesktop.DBus.Monitoring"/></policy></busconfig>"#,
                dir.path().display()
            ),
        )?;
        let mut daemon = Command::new("/usr/bin/dbus-daemon");
        use std::os::unix::process::CommandExt;
        // SAFETY: only the Linux parent death signal is set before exec.
        unsafe {
            daemon.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = daemon
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--print-address=1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut bus = Self(child, dir);
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().ok_or(Error::Storage)?).read_line(&mut address)?;
        if !address.starts_with(&format!("unix:path={}/bus,", bus.1.path().display())) {
            return Err(Error::Storage);
        }
        Ok((bus, address.trim().into()))
    }
}
fn state(entry: Entry) -> Shared {
    Arc::new(State {
        entry,
        pid: AtomicU32::new(0),
        #[cfg(test)]
        reads: AtomicU32::new(0),
        sessions: Mutex::default(),
    })
}
pub fn validate(path: &str, service: Option<&Metadata>) -> Result<()> {
    let app = match path {
        "/opt/google/chrome/chrome" => "chrome",
        "/usr/lib/chromium/chromium" => "chromium",
        _ => return Ok(()),
    };
    let attrs = &service.ok_or(Error::Invalid)?.attrs;
    if attrs.get("application").map(String::as_str) != Some(app)
        || attrs.get("xdg:schema").map(String::as_str)
            != Some("chrome_libsecret_os_crypt_password_v2")
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub fn launch(entry: Entry, wait: bool) -> Result<()> {
    let p = entry.program.as_ref().ok_or(Error::Invalid)?;
    validate(&p.path, entry.service.as_ref())?;
    let (actual, file) = crate::launch::Program::inspect(&p.path)?;
    if &actual != p {
        return Err(Error::Changed);
    }
    let (bus, address) = Bus::start()?;
    let state = state(entry);
    let service = zbus::block_on(serve(&address, state.clone())).map_err(|_| Error::Storage)?;
    let mut cmd = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
    use std::os::unix::process::CommandExt;
    cmd.arg0(&actual.path)
        .env_remove("KRYORBIT_FD")
        .env_remove("DBUS_STARTER_ADDRESS")
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if matches!(
        actual.path.as_str(),
        "/opt/google/chrome/chrome" | "/usr/lib/chromium/chromium"
    ) {
        cmd.arg("--password-store=gnome-libsecret");
    }
    let mut child = cmd.spawn()?;
    state.pid.store(child.id(), Ordering::Release);
    let finish = move || {
        let status = child.wait();
        state.pid.store(0, Ordering::Release);
        drop(service);
        drop(bus);
        status
    };
    if wait {
        if !finish()?.success() {
            return Err(Error::Storage);
        }
    } else {
        std::thread::spawn(finish);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use orbit_auth::Secret;
    fn fixture() -> Entry {
        Entry {
            id: String::new(),
            name: "Sample".into(),
            value: Secret::from("sample-only"),
            service: Some(Metadata {
                attrs: HashMap::from([("application".into(), "sample".into())]),
                mime: "text/plain".into(),
                ..Default::default()
            }),
            program: None,
            automatic: None,
        }
    }
    #[test]
    #[ignore = "uses an isolated bus and libsecret"]
    fn libsecret_lookup() {
        let (_bus, address) = Bus::start().unwrap();
        let s = state(fixture());
        let _c = zbus::block_on(serve(&address, s.clone())).unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env("KRYORBIT_TEST_BUS", &address)
            .args(["--exact", "provider::tests::client", "--ignored"]);
        let mut client = cmd.spawn().unwrap();
        s.pid.store(client.id(), Ordering::Release);
        assert!(client.wait().unwrap().success());
        assert_eq!(s.reads.load(Ordering::Acquire), 1);
        s.pid.store(0, Ordering::Release);
        assert!(cmd
            .env("KRYORBIT_DENY_TEST", "1")
            .status()
            .unwrap()
            .success());
        assert_eq!(s.reads.load(Ordering::Acquire), 1);
    }
    #[test]
    #[ignore = "called by libsecret_lookup in another process"]
    fn client() {
        let Ok(addr) = std::env::var("KRYORBIT_TEST_BUS") else {
            return;
        };
        assert!(addr.starts_with("unix:path=/tmp/kryorbit-"));
        assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), addr);
        let read = || {
            let source = crate::source::Source::connect()?;
            let rings = source.rings()?;
            assert_eq!((rings.len(), rings[0].items.len()), (1, 1));
            let item = &rings[0].items[0];
            assert_eq!(item.label, "Sample");
            source.read(&rings[0], item)
        };
        let result: Result<_> = read();
        if std::env::var_os("KRYORBIT_DENY_TEST").is_none() {
            assert!(result.unwrap().value.ct_eq(b"sample-only"));
        } else {
            assert!(result.is_err());
        }
    }
    #[test]
    #[ignore = "requires Google Chrome, disposable profile only"]
    fn chrome_fixture() {
        let tmp = tempfile::tempdir().unwrap();
        let (_bus, address) = Bus::start().unwrap();
        let mut entry = fixture();
        let attrs = &mut entry.service.as_mut().unwrap().attrs;
        attrs.insert("application".into(), "chrome".into());
        attrs.insert(
            "xdg:schema".into(),
            "chrome_libsecret_os_crypt_password_v2".into(),
        );
        validate("/opt/google/chrome/chrome", entry.service.as_ref()).unwrap();
        assert!(validate("/usr/lib/chromium/chromium", entry.service.as_ref()).is_err());
        let s = state(entry);
        let _c = zbus::block_on(serve(&address, s.clone())).unwrap();
        let (program, file) = crate::launch::Program::inspect("/opt/google/chrome/chrome").unwrap();
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
        cmd.arg0(program.path);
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
            .stdout(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        s.pid.store(child.id(), Ordering::Release);
        assert!(child.wait().unwrap().success());
        assert!(s.reads.load(Ordering::Acquire) > 0);
    }
}
