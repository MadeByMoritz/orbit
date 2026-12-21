// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Opt-in per-key user credentials. Never seal a master password or TOTP seed.
use crate::{
    crypto,
    launch::Program,
    vault::{Entry, Error, Result},
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use zeroize::Zeroizing;
const PREFIX: &str = "kryorbit-";
fn check(id: &str) -> Result<()> {
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || matches!(b, b'2'..=b'7'))
    {
        return Err(Error::Invalid);
    }
    Ok(())
}
fn credential(id: &str, mode: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    check(id)?;
    let mut cmd = Command::new("/usr/bin/systemd-creds");
    cmd.args([mode, "--user", &format!("--name={PREFIX}{id}"), "-", "-"]);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().ok_or(Error::Storage)?;
    let mut out = Zeroizing::new(Vec::with_capacity(65536));
    let mut stdout = child.stdout.take().ok_or(Error::Storage)?;
    let ok = std::thread::scope(|s| {
        let writer = s.spawn(move || input.write_all(data));
        let n = stdout.by_ref().take(65536).read_to_end(&mut out);
        drop(stdout);
        n.is_ok() && writer.join().is_ok_and(|r| r.is_ok())
    });
    if !child.wait()?.success() || !ok || out.is_empty() || out.len() == 65536 {
        return Err(Error::Storage);
    }
    Ok(out)
}
pub fn menu(dir: &Path, id: &str) -> PathBuf {
    dir.parent()
        .unwrap_or(dir)
        .join("applications")
        .join(format!("{PREFIX}{id}.desktop"))
}
fn save(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or(Error::Storage)?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|_| Error::Storage)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
pub fn revoke(dir: &Path, id: &str) -> Result<()> {
    check(id)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("launch-")
            && entry.file_type()?.is_file()
            && entry.metadata()?.len() <= 4096
            && fs::read_to_string(entry.path())?
                .split_once('\n')
                .is_some_and(|(key, _)| key == id)
        {
            fs::remove_file(entry.path())?;
        }
    }
    for path in [dir.join(id), menu(dir, id)] {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn enable(dir: &Path, entry: &mut Entry) -> Result<String> {
    let program = entry.program.as_ref().ok_or(Error::Invalid)?;
    crate::provider::validate(&program.path, entry.service.as_ref())?;
    if &Program::inspect(&program.path)?.0 != program {
        return Err(Error::Changed);
    }
    let label = Path::new(&program.path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid)?;
    if !label
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Error::Invalid);
    }
    let id = crypto::base32(&crypto::random::<20>()?[..]).to_string();
    let mut plain = Zeroizing::new(Vec::with_capacity(16384));
    serde_json::to_writer(&mut *plain, entry).map_err(|_| Error::Invalid)?;
    if plain.len() > 16384 {
        return Err(Error::Invalid);
    }
    let sealed = credential(&id, "encrypt", &plain)?;
    if credential(&id, "decrypt", &sealed)?.as_slice() != plain.as_slice() {
        return Err(Error::Storage);
    }
    let name = if label == "chrome" {
        "Google Chrome"
    } else {
        label
    };
    let desktop=format!("[Desktop Entry]\nType=Application\nName={name} (Kryorbit)\nExec=/usr/bin/kryorbit --start {id}\nIcon={}\nTerminal=false\nCategories=Utility;\n",if label=="chrome"{"google-chrome"}else{label});
    save(&dir.join(&id), &sealed)?;
    if let Err(e) = save(&menu(dir, &id), desktop.as_bytes()) {
        let _ = revoke(dir, &id);
        return Err(e);
    }
    if entry.service.is_some() {
        let marker = dir.join(format!("launch-{label}"));
        if let Err(e) = save(&marker, format!("{id}\n{}", program.path).as_bytes()) {
            let _ = revoke(dir, &id);
            return Err(e);
        }
    }
    entry.automatic = Some(id.clone());
    Ok(id)
}
pub fn open(dir: &Path, id: &str) -> Result<Entry> {
    check(id)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(id))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 65536 {
        return Err(Error::Invalid);
    }
    let mut data = vec![];
    file.take(65537).read_to_end(&mut data)?;
    let raw = credential(id, "decrypt", &data)?;
    let entry: Entry = serde_json::from_slice(&raw).map_err(|_| Error::Invalid)?;
    if entry.automatic.is_some() || entry.program.is_none() {
        return Err(Error::Invalid);
    }
    Ok(entry)
}
pub fn start(dir: &Path, id: &str, expected: Option<&str>) -> Result<()> {
    let entry = open(dir, id)?;
    if let Some(path) = expected {
        if entry.service.is_none() || entry.program.as_ref().is_none_or(|p| p.path != path) {
            return Err(Error::Changed);
        }
    }
    if entry.service.is_some() {
        crate::provider::launch(entry, true)
    } else {
        entry
            .program
            .ok_or(Error::Invalid)?
            .launch(Some(&entry.value))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn rejects_paths_and_invalid_ids() {
        for invalid in [
            "",
            "../vault",
            "../../../../etc/passwd",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "AAA;",
        ] {
            assert!(check(invalid).is_err());
        }
    }
    #[test]
    #[ignore = "uses the user systemd credential service and a disposable key"]
    fn automatic_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("kryorbit");
        let _store = crate::vault::Store::open(dir.clone()).unwrap();
        let mut e = Entry {
            id: String::new(),
            name: "Sample".into(),
            value: orbit_auth::Secret::from("sample-only"),
            program: Some(Program::inspect("/usr/bin/true").unwrap().0),
            service: None,
            automatic: None,
        };
        let id = enable(&dir, &mut e).unwrap();
        let launch = fs::read_to_string(menu(&dir, &id)).unwrap();
        assert!(!launch.contains("sample-only"));
        assert!(open(&dir, &id).unwrap().value.ct_eq(b"sample-only"));
        start(&dir, &id, None).unwrap();
        revoke(&dir, &id).unwrap();
        assert!(open(&dir, &id).is_err());
        assert!(!menu(&dir, &id).exists());
        e.automatic = None;
        e.service = Some(crate::provider::Metadata {
            mime: "text/plain".into(),
            ..Default::default()
        });
        let id = enable(&dir, &mut e).unwrap();
        let marker = dir.join("launch-true");
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            format!("{id}\n/usr/bin/true")
        );
        assert!(start(&dir, &id, Some("/usr/bin/false")).is_err());
        start(&dir, &id, Some("/usr/bin/true")).unwrap();
        revoke(&dir, &id).unwrap();
        assert!(!marker.exists());
    }
}
