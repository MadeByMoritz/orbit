// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! `orbit-mtp [<bus> <address>]`: shows the files of a phone on USB in a
//! folder until it is pulled out or the folder is unmounted. Writes the
//! path of the folder to the output once it is there.

mod device;
mod fs;
mod proto;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use device::Phone;
use tracing_subscriber::EnvFilter;

/// Access to a device comes a moment after the device.
const TRIES: u32 = 12;
const PAUSE: Duration = Duration::from_millis(250);
const LOOK: Duration = Duration::from_secs(1);

/// Where the folders of phones are, for this user only.
fn folder() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty())?;
    Some(PathBuf::from(runtime).join("orbit-phones"))
}

/// A folder named after the phone that is still free.
fn place(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let name: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { ' ' } else { c })
        .collect();
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let name = if name.is_empty() { "Handy" } else { name };
    for n in 1..20 {
        let path = parent.join(match n {
            1 => name.to_owned(),
            n => format!("{name} {n}"),
        });
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            // Left over, or another phone of the same kind.
            Err(_) if std::fs::remove_dir(&path).is_ok() => {
                if std::fs::create_dir(&path).is_ok() {
                    return Ok(path);
                }
            }
            Err(_) => {}
        }
    }
    Err("no free folder".into())
}

fn cache() -> PathBuf {
    let home = || std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"));
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    cache
        .or_else(home)
        .filter(|p| std::fs::create_dir_all(p).is_ok())
        .unwrap_or_else(std::env::temp_dir)
}

fn connect(wanted: Option<(u8, u8)>) -> Result<(nusb::DeviceInfo, Phone), String> {
    let mut last = String::from("no phone found");
    for _ in 0..TRIES {
        if let Some(found) = device::find(wanted) {
            match Phone::open(&found) {
                Ok(phone) => return Ok((found, phone)),
                Err(e) => last = e,
            }
        }
        std::thread::sleep(PAUSE);
    }
    Err(last)
}

fn run(wanted: Option<(u8, u8)>) -> Result<(), String> {
    let parent = folder().ok_or("XDG_RUNTIME_DIR is not set")?;
    let (device, phone) = connect(wanted)?;
    std::fs::create_dir_all(&parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let name = match device.product_string() {
        Some(p) if !p.trim().is_empty() => p.to_owned(),
        _ => phone.info.model.clone(),
    };
    tracing::info!(maker = %phone.info.maker, model = %phone.info.model, "phone");
    let path = place(&parent, &name)?;
    let gone = Arc::new(AtomicBool::new(false));
    let files = fs::Files::new(phone, cache(), Arc::clone(&gone));
    let mut config = fuser::Config::default();
    config.mount_options = vec![
        fuser::MountOption::FSName(format!("orbit-mtp:{name}")),
        fuser::MountOption::Subtype("orbit-mtp".into()),
        fuser::MountOption::NoDev,
        fuser::MountOption::NoSuid,
        fuser::MountOption::NoExec,
        fuser::MountOption::DefaultPermissions,
    ];
    let session = fuser::spawn_mount(files, &path, &config).map_err(|e| {
        let _ = std::fs::remove_dir(&path);
        format!("{}: {e}", path.display())
    })?;
    println!("{}", path.display());
    let node = PathBuf::from(format!(
        "/dev/bus/usb/{:03}/{:03}",
        device.busnum(),
        device.device_address()
    ));
    while !gone.load(Ordering::Relaxed) && node.exists() && mounted(&path) {
        std::thread::sleep(LOOK);
    }
    tracing::info!("phone is gone or was ejected");
    drop(session);
    let _ = std::fs::remove_dir(&path);
    Ok(())
}

fn mounted(path: &Path) -> bool {
    let wanted = path.to_string_lossy().replace(' ', "\\040");
    std::fs::read_to_string("/proc/self/mounts").is_ok_and(|m| {
        m.lines()
            .any(|l| l.split(' ').nth(1) == Some(wanted.as_str()))
    })
}

fn main() -> ExitCode {
    orbit_cli::standard!("[BUS ADDRESS]");
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("ORBIT_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = orbit_cli::args().skip(1).collect();
    let wanted = match args.as_slice() {
        [] => None,
        [bus, address] => match (bus.parse(), address.parse()) {
            (Ok(b), Ok(a)) => Some((b, a)),
            _ => return ExitCode::from(2),
        },
        _ => {
            eprintln!("orbit-mtp [<bus> <address>]");
            return ExitCode::from(2);
        }
    };
    match run(wanted) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_of_the_same_name_get_their_own_folder() {
        let dir = std::env::temp_dir().join(format!("orbit-mtp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let first = place(&dir, "Pixel 7").unwrap_or_default();
        assert_eq!(first, dir.join("Pixel 7"));
        // In use: not empty, as a mounted one is.
        std::fs::write(first.join("x"), "").unwrap_or_default();
        assert_eq!(place(&dir, "Pixel 7").ok(), Some(dir.join("Pixel 7 2")));
        assert_eq!(place(&dir, " ../a/b ").ok(), Some(dir.join("a b")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
