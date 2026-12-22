// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Who is asking. A program is known by its executable, a sandboxed one by
//! the ID its sandbox gives it. Names a client states itself never count.
//!
//! This separates programs from each other. It is no defence against hostile
//! code running in the same account, which can control those programs.
use crate::vault::{Error, Result};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Identity {
    /// Executable that only the administrator can change. Updates keep it.
    System(PathBuf),
    /// Any other executable, bound to its content.
    Own {
        path: PathBuf,
        digest: Vec<u8>,
    },
    Flatpak(String),
}

/// Programs that run other people's code: allowing one allows every script.
const INTERPRETERS: &[&str] = &[
    "secret-tool",
    "bash",
    "bun",
    "busybox",
    "bwrap",
    "dash",
    "deno",
    "dotnet",
    "electron",
    "env",
    "expect",
    "fish",
    "gdb",
    "gjs",
    "guile",
    "java",
    "ksh",
    "ld",
    "lua",
    "luajit",
    "mono",
    "node",
    "nodejs",
    "perl",
    "php",
    "pwsh",
    "pypy",
    "python",
    "qemu",
    "ruby",
    "sh",
    "tclsh",
    "wine",
    "wish",
    "xdg-dbus-proxy",
    "zsh",
];

impl Identity {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::System(p) | Self::Own { path: p, .. } => Some(p),
            Self::Flatpak(_) => None,
        }
    }
    /// What the user sees below the name.
    pub fn detail(&self) -> String {
        match self {
            Self::System(p) | Self::Own { path: p, .. } => p.display().to_string(),
            Self::Flatpak(id) => format!("Flatpak · {id}"),
        }
    }
    pub fn interpreter(&self) -> bool {
        self.path()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                // python3.13, gjs-console, ld-linux-x86-64.so.2
                [n, n.split('-').next().unwrap_or(n)].iter().any(|n| {
                    let stem = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
                    INTERPRETERS.contains(&stem)
                })
            })
    }
    /// Its program is not there any more. An AppImage is only there while it
    /// runs, so nobody can tell.
    pub fn gone(&self) -> bool {
        self.path().is_some_and(|p| {
            let image = p
                .strip_prefix("/tmp")
                .ok()
                .and_then(|rest| rest.components().next())
                .and_then(|c| c.as_os_str().to_str())
                .is_some_and(|m| m.starts_with(".mount_") || m.starts_with("appimage_extracted_"));
            !image && matches!(p.try_exists(), Ok(false))
        })
    }
    /// Another version may be at another place, but is still called the same.
    pub fn same_file_name(&self, other: &Self) -> bool {
        let name = |i: &Self| i.path().and_then(Path::file_name).map(ToOwned::to_owned);
        name(self).is_some_and(|n| name(other) == Some(n))
    }
    /// Access without a question needs an identity nobody can borrow easily.
    pub fn may_skip_password(&self) -> bool {
        !matches!(self, Self::Own { .. }) && !self.interpreter()
    }
    /// The file name, for programs without a menu entry.
    pub fn fallback_name(&self) -> String {
        match self {
            Self::System(p) | Self::Own { path: p, .. } => p
                .file_name()
                .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into()),
            Self::Flatpak(id) => id.clone(),
        }
    }
    /// A program chosen by its path.
    pub fn of_path(path: &str) -> Result<Self> {
        let p = Path::new(path);
        if !p.is_absolute() || path.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let real = p.canonicalize().map_err(|_| Error::Invalid)?;
        let mut file = File::open(&real).map_err(|_| Error::Invalid)?;
        let m = file.metadata()?;
        let mut magic = [0; 4];
        if !m.is_file() || m.mode() & 0o111 == 0 || file.read_exact(&mut magic).is_err() {
            return Err(Error::Invalid);
        }
        // A script runs as its interpreter; the path would never match.
        if &magic != b"\x7fELF" {
            return Err(Error::Script);
        }
        if system_owned(&real) {
            return Ok(Self::System(real));
        }
        Ok(Self::Own {
            digest: digest_of(&real)?,
            path: real,
        })
    }
}

/// Neither the file nor a directory above it is writable by ordinary users.
pub fn system_owned(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().all(|p| {
            p.symlink_metadata()
                .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0 && !m.is_symlink())
        })
}
fn digest_of(path: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut h = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finish().as_ref().to_vec());
        }
        h.update(&buf[..n]);
    }
}

/// `name` of the sandbox description Flatpak puts into every instance and
/// into the D-Bus proxy that speaks for it.
fn flatpak(pid: u32) -> Result<Option<String>> {
    let path = format!("/proc/{pid}/root/.flatpak-info");
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut group = "";
            for line in text.lines() {
                if line.starts_with('[') {
                    group = line;
                } else if group == "[Application]" {
                    if let Some(id) = line.strip_prefix("name=") {
                        if valid_app_id(id) {
                            return Ok(Some(id.to_owned()));
                        }
                    }
                }
            }
            Err(Error::Invalid)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        // Not being allowed to look is not the same as not being sandboxed.
        Err(_) => Err(Error::Invalid),
    }
}
/// An AppImage runs from a mount point with six random characters at the
/// end. Without them, the program is found again at its next start.
fn stable(path: PathBuf) -> PathBuf {
    let Ok(rest) = path.strip_prefix("/tmp") else {
        return path;
    };
    let mut parts = rest.components();
    let mount = parts.next().and_then(|c| c.as_os_str().to_str());
    match mount.and_then(|m| m.len().checked_sub(6).and_then(|n| m.get(..n))) {
        Some(name) if name.starts_with(".mount_") => {
            Path::new("/tmp").join(name).join(parts.as_path())
        }
        _ => path,
    }
}
pub fn valid_app_id(s: &str) -> bool {
    s.len() <= 255
        && s.split('.').count() >= 2
        && s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
}

/// The identity of a running process.
pub fn of_process(pid: u32) -> Result<Identity> {
    if let Some(id) = flatpak(pid)? {
        return Ok(Identity::Flatpak(id));
    }
    let exe = PathBuf::from(format!("/proc/{pid}/exe"));
    let running = std::fs::metadata(&exe)?;
    let link = std::fs::read_link(&exe)?;
    let same = |path: &Path| {
        path.metadata().is_ok_and(|m| {
            m.dev() == running.dev() && m.ino() == running.ino() && m.ctime() == running.ctime()
        })
    };
    if same(&link) {
        let real = link.canonicalize()?;
        if system_owned(&real) {
            return Ok(Identity::System(real));
        }
        return Ok(Identity::Own {
            digest: digest_of(&exe)?,
            path: stable(real),
        });
    }
    // Updated while running: the old file is gone, its owner is still known.
    // Another mount namespace could show any path, so it has to be ours.
    let text = link.to_str().ok_or(Error::Invalid)?;
    let path = Path::new(text.strip_suffix(" (deleted)").ok_or(Error::Invalid)?);
    let ns = |p: &str| std::fs::read_link(format!("/proc/{p}/ns/mnt"));
    if running.nlink() == 0
        && running.uid() == 0
        && running.mode() & 0o022 == 0
        && path.parent().is_some_and(system_owned)
        && ns(&pid.to_string())? == ns("self")?
    {
        return Ok(Identity::System(path.to_owned()));
    }
    Err(Error::Invalid)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn programs_are_told_apart() {
        let own = of_process(std::process::id()).unwrap();
        // Built and run by root, as in a container, the test itself is a
        // program of the system.
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        if system_owned(&exe) {
            assert_eq!(own, Identity::System(exe));
        } else {
            assert!(matches!(&own, Identity::Own { digest, .. } if digest.len() == 32));
            assert!(!own.may_skip_password());
        }
        assert_eq!(
            Identity::of_path(own.path().unwrap().to_str().unwrap()).unwrap(),
            own
        );
        let system = Identity::of_path("/usr/bin/true").unwrap();
        assert_eq!(system, Identity::System("/usr/bin/true".into()));
        assert!(system.may_skip_password());
        let mut child = std::process::Command::new("/usr/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        // The child is this test until exec is through.
        let seen = (0..100).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            of_process(child.id()).ok().filter(|i| i != &own)
        });
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(seen, Some(Identity::System("/usr/bin/sleep".into())));
        for bad in [
            "true",
            "/etc/passwd",
            "/nonexistent",
            "/usr/bin/tr\nue",
            "/usr/bin",
        ] {
            assert!(Identity::of_path(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn replaced_while_running_keeps_only_foreign_programs_out() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("program");
        std::fs::copy("/usr/bin/sleep", &copy).unwrap();
        // Other tests start programs too, and until they run, those hold the
        // copy open for writing.
        let mut child = (0..100)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                std::process::Command::new(&copy).arg("5").spawn().ok()
            })
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(matches!(of_process(child.id()), Ok(Identity::Own { .. })));
        std::fs::remove_file(&copy).unwrap();
        assert!(of_process(child.id()).is_err());
        child.kill().unwrap();
        child.wait().unwrap();
    }
    #[test]
    fn appimages_keep_their_place() {
        let at = |p: &str| stable(p.into()).to_str().unwrap().to_owned();
        assert_eq!(
            at("/tmp/.mount_ObsidiaB3xYz/usr/app"),
            "/tmp/.mount_Obsidi/usr/app"
        );
        for other in [
            "/tmp/.mount_/app",
            "/tmp/tool",
            "/opt/.mount_AbcdefXXXXXX/app",
        ] {
            assert_eq!(at(other), other);
        }
    }
    #[test]
    fn interpreters_never_skip_the_password() {
        for p in [
            "/usr/bin/python3.13",
            "/usr/bin/bash",
            "/usr/bin/node",
            "/usr/bin/perl",
            "/usr/bin/perl5.40-x86_64-linux-gnu",
            "/usr/bin/gjs-console",
            "/usr/bin/mono-sgen",
            "/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
        ] {
            assert!(!Identity::System(p.into()).may_skip_password(), "{p}");
        }
        assert!(Identity::System("/opt/google/chrome/chrome".into()).may_skip_password());
        assert!(valid_app_id("org.example.App") && !valid_app_id("app") && !valid_app_id("a..b"));
    }
}
