// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `kryorbit --service`, a user unit the session starts before any program.
//! It takes over from GNOME Keyring only after the user chose it, or when
//! there is nothing to take over.
use crate::{
    migrate, screen,
    service::{self, Core},
    source::{BUS, OWN},
    vault::{private_dir, write, Error, Result, Store},
};
use orbit_i18n::tr;
use std::{
    collections::HashMap,
    io::Write as _,
    os::linux::net::SocketAddrExt,
    os::unix::net::{SocketAddr, UnixDatagram},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use zbus::{
    fdo::{RequestNameFlags, RequestNameReply},
    Connection, OwnedObjectPath, Proxy, Variant,
};

const UNIT: &str = "kryorbit.service";
const GNOME_DAEMON: &str = "/usr/bin/gnome-keyring-daemon";

/// Which keyring programs reach. Survives updates beside the vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Kryorbit,
    Gnome,
}
fn choice_file(dir: &Path) -> PathBuf {
    dir.join("service")
}
pub fn chosen(dir: &Path) -> Option<Choice> {
    match std::fs::read_to_string(choice_file(dir)).ok()?.trim() {
        "kryorbit" => Some(Choice::Kryorbit),
        "gnome" => Some(Choice::Gnome),
        _ => None,
    }
}
pub fn choose(dir: &Path, c: Choice) -> Result<()> {
    private_dir(dir)?;
    let text = match c {
        Choice::Kryorbit => "kryorbit\n",
        Choice::Gnome => "gnome\n",
    };
    write(&choice_file(dir), text.as_bytes())
}
/// GNOME Keyring has files with keys here.
pub fn old_keyrings(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|list| {
        list.flatten()
            .any(|f| f.path().extension().is_some_and(|e| e == "keyring"))
    })
}
/// Without a choice, old keys keep their service until they are copied.
pub fn active(dir: &Path, keyrings: &Path, installed: bool) -> bool {
    match chosen(dir) {
        Some(c) => c == Choice::Kryorbit,
        None => !installed || !old_keyrings(keyrings),
    }
}
pub fn is_active() -> bool {
    active(
        &Store::default_dir(),
        &migrate::keyrings(),
        Path::new(GNOME_DAEMON).exists(),
    )
}

/// While Kryorbit is chosen, a program that needs the service starts this
/// one. Files in the runtime directory come before those of packages.
fn activation() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    let dir = base.join("dbus-1/services");
    dir.is_absolute()
        .then(|| dir.join(format!("{BUS}.service")))
}
async fn announce(c: &Connection, on: bool) -> Result<()> {
    let path = activation().ok_or(Error::Missing)?;
    if on {
        // The runtime directory itself is the private one.
        std::fs::create_dir_all(path.parent().ok_or(Error::Missing)?)?;
        let text = format!("[D-BUS Service]\nName={BUS}\nExec=/bin/false\nSystemdService={UNIT}\n");
        write(&path, text.as_bytes())?;
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        }
    }
    let bus = dbus(c).await.map_err(|_| Error::Missing)?;
    let done: zbus::Result<()> = bus.call("ReloadConfig", &()).await;
    done.map_err(|_| Error::Missing)
}
async fn dbus(c: &Connection) -> zbus::Result<Proxy<'_>> {
    let name = "org.freedesktop.DBus";
    Proxy::new(c, name, "/org/freedesktop/DBus", name).await
}
/// Tells the user once that there are keys to take over.
fn hint(dir: &Path) -> Result<()> {
    let mark = dir.join("hinted");
    if chosen(dir).is_some() || mark.try_exists()? {
        return Ok(());
    }
    private_dir(dir)?;
    let sent = zbus::block_on(async {
        let c = Connection::session().await?;
        let bus = dbus(&c).await?;
        let name = "org.freedesktop.Notifications";
        // The desktop comes up after this service.
        for _ in 0..120 {
            if bus.call("NameHasOwner", &(name,)).await? {
                let n = Proxy::new(&c, name, "/org/freedesktop/Notifications", name).await?;
                let (title, text) = (
                    tr("Kryorbit kann GNOME Keyring ablösen"),
                    tr("In Kryorbit unter „Übernahme“ lassen sich alle Schlüssel kopieren. Die Originale bleiben unverändert, und bis dahin bleibt alles, wie es ist."),
                );
                let hints =
                    HashMap::from([("desktop-entry", Variant::from("org.pinkstaros.Kryorbit"))]);
                let actions: [&str; 0] = [];
                let icon = "password-manager";
                let _: u32 = n
                    .call(
                        "Notify",
                        &(
                            "Kryorbit",
                            0u32,
                            icon,
                            title,
                            text,
                            &actions[..],
                            hints,
                            -1i32,
                        ),
                    )
                    .await?;
                return Ok(true);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok::<_, zbus::Error>(false)
    });
    if sent.map_err(|_| Error::Missing)? {
        write(&mark, b"")?;
    }
    Ok(())
}
/// Tells systemd that programs can come now.
fn ready() {
    let Some(at) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let result = (|| {
        let bytes = at.as_encoded_bytes();
        let addr = match bytes.strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(&at)?,
        };
        UnixDatagram::unbound()?.send_to_addr(b"READY=1", &addr)
    })();
    if let Err(e) = result {
        tracing::warn!("systemd not told: {e}");
    }
}

/// Ends GNOME Keyring if it has this name. It writes every change to disk at
/// once and its files stay as they are.
async fn end_gnome(bus: &Proxy<'_>, name: &str) -> bool {
    let owner: zbus::Result<String> = bus.call("GetNameOwner", &(name,)).await;
    let Ok(owner) = owner else { return true };
    let pid: zbus::Result<u32> = bus
        .call("GetConnectionUnixProcessID", &(owner.as_str(),))
        .await;
    let Some(pid) = pid.ok().and_then(|p| libc::pid_t::try_from(p).ok()) else {
        return true;
    };
    // SAFETY: pidfd_open takes two integers and returns a new descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return true;
    }
    // SAFETY: the descriptor was just returned to us and nothing else owns it.
    let fd: std::os::fd::OwnedFd = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd as i32) };
    // Looked at after opening, so the descriptor means this very program.
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
    if exe.is_ok_and(|e| e == Path::new(GNOME_DAEMON)) {
        use std::os::fd::AsRawFd;
        // SAFETY: a valid descriptor, no signal information, no flags.
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                libc::SIGTERM,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        return true;
    }
    false
}
async fn take_name(c: &Connection) -> zbus::Result<bool> {
    let bus = dbus(c).await?;
    let end = Instant::now() + Duration::from_secs(5);
    let once = RequestNameFlags::DO_NOT_QUEUE;
    loop {
        match c.request_name_with_flags(BUS, once).await {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => return Ok(true),
            Ok(_) | Err(zbus::Error::NameTaken) => {}
            Err(e) => return Err(e),
        }
        if !end_gnome(&bus, BUS).await || Instant::now() > end {
            // Someone else's service. It is ours when that one ends.
            c.request_name_with_flags(BUS, Default::default()).await?;
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
pub fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    if !is_active() {
        zbus::block_on(async {
            let c = Connection::session().await.map_err(|_| Error::Missing)?;
            announce(&c, false).await
        })
        .map_err(|e| format!("{e:?}"))?;
        ready();
        tracing::info!("GNOME Keyring is the chosen service");
        if let Err(e) = hint(&Store::default_dir()) {
            tracing::debug!(error = ?e, "no hint shown");
        }
        return Ok(());
    }
    let store = Store::open(Store::default_dir()).map_err(|e| format!("store: {e:?}"))?;
    let core = Core::new(store);
    zbus::block_on(async {
        let c = Connection::session().await?;
        service::serve(&c, &core).await?;
        if let Err(e) = announce(&c, true).await {
            tracing::warn!(error = ?e, "activation not redirected");
        }
        // The dialog asks who owns this before it believes a question.
        c.request_name(OWN).await?;
        if take_name(&c).await? {
            tracing::info!("keyring service ready");
        } else {
            tracing::warn!("another keyring service is running, waiting for its end");
        }
        ready();
        let screen = core.clone();
        screen::follow(move || {
            screen.lock();
            true
        });
        service::watch(&c, &core).await
    })?;
    Ok(())
}

async fn systemd(method: &'static str) -> zbus::Result<()> {
    let c = Connection::session().await?;
    let m = Proxy::new(
        &c,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await?;
    let _: OwnedObjectPath = m.call(method, &(UNIT, "replace")).await?;
    Ok(())
}
/// Makes a choice count in the running session.
pub fn switch(c: Choice) -> Result<()> {
    choose(&Store::default_dir(), c)?;
    // Stopping removes the redirected activation as well, see the unit.
    let method = match c {
        Choice::Kryorbit => "RestartUnit",
        Choice::Gnome => "StopUnit",
    };
    zbus::block_on(systemd(method)).map_err(|_| Error::Missing)
}
/// Opened to copy from it, GNOME Keyring waits for the name and would answer
/// programs in the moment this service restarts.
pub fn close_gnome() {
    if serving() != Serving::Kryorbit {
        return;
    }
    let _: zbus::Result<bool> = zbus::block_on(async {
        let c = Connection::session().await?;
        Ok(end_gnome(&dbus(&c).await?, crate::source::GNOME).await)
    });
}
/// Who answers programs at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Serving {
    Kryorbit,
    Other,
    Nobody,
}
pub fn serving() -> Serving {
    zbus::block_on(async {
        let c = Connection::session().await?;
        let bus = dbus(&c).await?;
        let owner: zbus::Result<String> = bus.call("GetNameOwner", &(BUS,)).await;
        let own: zbus::Result<String> = bus.call("GetNameOwner", &(OWN,)).await;
        Ok::<_, zbus::Error>(match (owner, own) {
            (Ok(a), Ok(b)) if a == b => Serving::Kryorbit,
            (Ok(_), _) => Serving::Other,
            _ => Serving::Nobody,
        })
    })
    .unwrap_or(Serving::Nobody)
}
/// `kryorbit --status`: how things stand, without names or values of keys.
pub fn status(out: &mut impl std::io::Write) -> std::io::Result<()> {
    let dir = Store::default_dir();
    let mut text = Vec::new();
    writeln!(
        text,
        "chosen: {}",
        if is_active() { "kryorbit" } else { "gnome" }
    )?;
    writeln!(
        text,
        "serving: {}",
        format!("{:?}", serving()).to_lowercase()
    )?;
    let index = Store::open(dir).and_then(|s| Ok((s.exists()?, s.index())));
    match index {
        Ok((false, _)) => writeln!(text, "vault: none")?,
        Ok((true, Ok(i))) => {
            writeln!(
                text,
                "vault: ok, second factor {}",
                if i.two { "on" } else { "off" }
            )?;
            writeln!(text, "collected keys: {}", i.count(None))?;
            for a in &i.apps {
                let state = if a.broken { ", damaged" } else { "" };
                let n = i.count(Some(&a.id));
                writeln!(text, "app: {} ({:?}, {n} keys{state})", a.name, a.policy)?;
            }
        }
        // Written by the first unlock after an update from 1.1.7.
        Ok((true, Err(_))) => writeln!(text, "vault: unlock it once in Kryorbit")?,
        Err(_) => writeln!(text, "vault: not readable")?,
    }
    out.write_all(&text)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn old_keys_keep_their_service_until_chosen() {
        let d = tempfile::tempdir().unwrap();
        let (dir, rings) = (d.path().join("kryorbit"), d.path().join("keyrings"));
        assert!(active(&dir, &rings, true));
        std::fs::create_dir(&rings).unwrap();
        std::fs::write(rings.join("user.keystore"), b"").unwrap();
        assert!(active(&dir, &rings, true));
        std::fs::write(rings.join("Default_Keyring.keyring"), b"x").unwrap();
        assert!(!active(&dir, &rings, true));
        assert!(active(&dir, &rings, false));
        choose(&dir, Choice::Kryorbit).unwrap();
        assert!(active(&dir, &rings, true));
        choose(&dir, Choice::Gnome).unwrap();
        assert!(!active(&dir, &rings, false));
        assert_eq!(chosen(&dir), Some(Choice::Gnome));
    }
}
