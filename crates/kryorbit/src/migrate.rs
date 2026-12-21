// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Copies the keys of another keyring into the vault and accounts for every
//! single one. The source is never changed. Before the first copy is stored,
//! the files of the old keyring and of the vault are backed up. Afterwards
//! the vault is read from disk again and compared with what was read before.
use crate::{
    source::{Ring, Source},
    vault::{self, private_dir, write, Entry, Error, Key, Result, Store},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Imported,
    /// The same key is already in the vault.
    Same,
    /// Belongs to the running session only.
    Volatile,
    Locked,
    Unreadable,
    TooLarge,
    Full,
    /// Stored, but reading it back gave something else.
    Unverified,
}
impl Outcome {
    pub fn skipped(self) -> bool {
        matches!(self, Self::Same | Self::Volatile)
    }
    pub fn failed(self) -> bool {
        !self.skipped() && self != Self::Imported
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Line {
    pub name: String,
    pub ring: String,
    pub outcome: Outcome,
    #[serde(default)]
    pub id: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub at: u64,
    pub lines: Vec<Line>,
    /// Keyrings that were locked and showed no items.
    pub locked: Vec<String>,
    /// The directory below the data directory with the copies of the files.
    pub backup: String,
}
impl Report {
    pub fn found(&self) -> usize {
        self.lines.len()
    }
    pub fn imported(&self) -> usize {
        self.count(|o| o == Outcome::Imported)
    }
    pub fn skipped(&self) -> usize {
        self.count(Outcome::skipped)
    }
    pub fn failed(&self) -> usize {
        self.count(Outcome::failed)
    }
    fn count(&self, f: impl Fn(Outcome) -> bool) -> usize {
        self.lines.iter().filter(|l| f(l.outcome)).count()
    }
    /// Nothing stayed behind that would be missing without the old service.
    pub fn complete(&self) -> bool {
        self.failed() == 0 && self.locked.is_empty()
    }
}

fn equal(a: &Entry, b: &Entry) -> bool {
    let same = match (a.attrs(), b.attrs()) {
        (Some(a), Some(b)) => Entry::alike(a, b),
        (a, b) => a.is_none() && b.is_none(),
    };
    same && a.value.ct_eq(b.value.expose())
}
/// What was read, before anything is written.
pub struct Batch {
    entries: Vec<Entry>,
    pub report: Report,
}
/// Reads everything. Needs no vault, so nothing is locked meanwhile.
pub fn read(source: &Source, rings: &[Ring]) -> Batch {
    let mut b = Batch {
        entries: vec![],
        report: Report {
            at: vault::now(),
            ..Default::default()
        },
    };
    for ring in rings {
        if ring.locked && ring.items.is_empty() {
            b.report.locked.push(ring.name.clone());
        }
        for item in &ring.items {
            let mut id = String::new();
            let outcome = if ring.volatile {
                Outcome::Volatile
            } else if item.broken {
                Outcome::Unreadable
            } else if ring.locked || item.locked {
                Outcome::Locked
            } else {
                match source.read(ring, item) {
                    Ok(e) => {
                        id.clone_from(&e.id);
                        b.entries.push(e);
                        Outcome::Imported
                    }
                    Err(Error::Full) => Outcome::TooLarge,
                    Err(_) => Outcome::Unreadable,
                }
            };
            b.report.lines.push(Line {
                name: item.label.clone(),
                ring: ring.name.clone(),
                outcome,
                id,
            });
        }
    }
    b
}
/// Stores a batch and returns the report, which is part of the vault.
pub fn commit(store: &Store, key: &Key, b: Batch, keyrings: &Path) -> Result<Report> {
    let Batch {
        entries,
        mut report,
    } = b;
    let g = store.guard()?;
    let mut v = store.load(&g, key)?;
    report.backup = backup(store, keyrings, report.at)?;
    let mut ids = vec![];
    let mark = |report: &mut Report, id: &str, outcome| {
        for line in report.lines.iter_mut().filter(|l| l.id == id) {
            line.outcome = outcome;
        }
    };
    for e in entries {
        if v.entries.iter().any(|old| equal(old, &e)) {
            mark(&mut report, &e.id, Outcome::Same);
        } else if v.entries.len() >= vault::MAX {
            mark(&mut report, &e.id, Outcome::Full);
        } else {
            ids.push(e.id.clone());
            v.entries.push(e);
        }
    }
    v.report = Some(report.clone());
    store.save(&g, &v, key)?;
    // From the disk, not from memory.
    let saved = store.load(&g, key)?;
    let bad: Vec<_> = ids
        .iter()
        .filter(|id| {
            let find = |v: &'_ vault::Vault| v.entries.iter().position(|e| &&e.id == id);
            !matches!((find(&v), find(&saved)), (Some(a), Some(b)) if {
                let (a, b) = (&v.entries[a], &saved.entries[b]);
                equal(a, b) && a.name == b.name
                    && a.service.as_ref().map(|m| (&m.mime, m.created, m.modified))
                        == b.service.as_ref().map(|m| (&m.mime, m.created, m.modified))
            })
        })
        .cloned()
        .collect();
    if !bad.is_empty() {
        for id in &bad {
            mark(&mut report, id, Outcome::Unverified);
        }
        v.report = Some(report.clone());
        store.save(&g, &v, key)?;
    }
    Ok(report)
}

/// Where GNOME Keyring keeps its files.
pub fn keyrings() -> PathBuf {
    orbit_xdg::BaseDirs::from_process()
        .data_home
        .join("keyrings")
}
fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
/// Copies of the old keyring files and the vault with checksums that
/// `sha256sum -c` understands. Returns the name of the new directory.
fn backup(store: &Store, keyrings: &Path, at: u64) -> Result<String> {
    let base = store.dir.join("backup");
    private_dir(&base)?;
    let mut name = format!("import-{at}");
    let mut n = 1;
    while base.join(&name).try_exists()? {
        n += 1;
        name = format!("import-{at}-{n}");
    }
    // Complete under its final name or not there at all.
    let tmp = tempfile::Builder::new()
        .prefix(".new-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(&base)?;
    let mut sums = String::new();
    let mut copy = |from: &Path, to: &str| -> Result<()> {
        let data = zeroize::Zeroizing::new(std::fs::read(from)?);
        let path = tmp.path().join(to);
        private_dir(path.parent().ok_or(Error::Storage)?)?;
        write(&path, &data)?;
        if std::fs::read(&path)? != *data {
            return Err(Error::Storage);
        }
        sums += &format!("{}  {to}\n", hex(&crate::crypto::hash(&data)));
        Ok(())
    };
    match std::fs::read_dir(keyrings) {
        Ok(list) => {
            for file in list {
                let file = file?;
                let label = file.file_name().into_string().map_err(|_| Error::Storage)?;
                if file.metadata()?.is_file() && !label.contains(['\n', '\\']) {
                    copy(&file.path(), &format!("keyrings/{label}"))?;
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    copy(&store.dir.join("vault"), "vault")?;
    write(&tmp.path().join("SHA256SUMS"), sums.as_bytes())?;
    std::fs::rename(tmp.keep(), base.join(&name))?;
    std::fs::File::open(&base)?.sync_all()?;
    Ok(name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::vault::{tests::entry, tests::store, Vault};
    use orbit_auth::Secret;
    fn batch(entries: Vec<Entry>) -> Batch {
        let lines = entries
            .iter()
            .map(|e| Line {
                name: e.name.clone(),
                ring: "Old".into(),
                outcome: Outcome::Imported,
                id: e.id.clone(),
            })
            .collect();
        Batch {
            entries,
            report: Report {
                at: 1,
                lines,
                ..Default::default()
            },
        }
    }
    #[test]
    fn every_key_is_accounted_for() {
        let (d, s) = store();
        let pw = Secret::from("fixture master password");
        let key = s
            .create(&s.guard().unwrap(), &Vault::default(), &pw)
            .unwrap();
        let rings = d.path().join("keyrings");
        std::fs::create_dir(&rings).unwrap();
        std::fs::write(rings.join("Default.keyring"), b"old file").unwrap();
        let a = [("application", "a")];
        let two = || {
            batch(vec![
                entry("Same name", &a, b"first"),
                // Same attributes, another value: both stay.
                entry("Same name", &a, b"second"),
                entry("Binary", &[], &[0, 255, 10]),
                // A real duplicate within the source.
                entry("Again", &a, b"first"),
            ])
        };
        let r = commit(&s, &key, two(), &rings).unwrap();
        assert_eq!(
            (r.found(), r.imported(), r.skipped(), r.failed()),
            (4, 3, 1, 0)
        );
        assert!(r.complete());
        let again = commit(&s, &key, two(), &rings).unwrap();
        assert_eq!((again.imported(), again.skipped()), (0, 4));
        assert_ne!(r.backup, again.backup);
        // A new process with nothing but the password.
        let v = s.unlock(&s.guard().unwrap(), &pw).unwrap().0;
        assert_eq!(v.entries.len(), 3);
        assert!(v.entries[2].value.ct_eq(&[0, 255, 10]));
        assert_eq!(v.report.unwrap().found(), 4);
        let dir = s.dir.join("backup").join(&r.backup);
        assert_eq!(
            std::fs::read(dir.join("keyrings/Default.keyring")).unwrap(),
            b"old file"
        );
        assert_eq!(
            std::fs::read(rings.join("Default.keyring")).unwrap(),
            b"old file"
        );
        let ok = std::process::Command::new("sha256sum")
            .args(["--check", "--quiet", "SHA256SUMS"])
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(ok.success());
    }
    #[test]
    fn nothing_is_stored_without_a_backup() {
        let (d, s) = store();
        let pw = Secret::from("fixture master password");
        let key = s
            .create(&s.guard().unwrap(), &Vault::default(), &pw)
            .unwrap();
        // A file where the directory should be cannot be backed up.
        let rings = d.path().join("keyrings");
        std::fs::write(&rings, b"").unwrap();
        assert!(commit(&s, &key, batch(vec![entry("A", &[], b"a")]), &rings).is_err());
        assert!(s
            .load(&s.guard().unwrap(), &key)
            .unwrap()
            .entries
            .is_empty());
    }
    /// Against a real GNOME Keyring with the kinds of keys browsers and
    /// portals leave there.
    #[test]
    #[ignore = "run through dev/kryorbit/isolated.sh"]
    fn from_gnome_keyring() {
        crate::testkit::fill_gnome_keyring();
        // GNOME Keyring lists a key it made for the portal without an object.
        let menu = keyrings().with_file_name("applications");
        std::fs::create_dir_all(&menu).unwrap();
        let text = "[Desktop Entry]\nType=Application\nName=Fresh\nExec=true\n";
        std::fs::write(menu.join("org.example.Fresh.desktop"), text).unwrap();
        let fresh = crate::testkit::portal_key("org.example.Fresh").unwrap();
        let source = Source::connect().unwrap();
        let rings = source.rings().unwrap();
        let expected = crate::testkit::KEYS.len() + 1;
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let key = s
            .create(&s.guard().unwrap(), &Vault::default(), &pw)
            .unwrap();
        let r = commit(&s, &key, read(&source, &rings), &keyrings()).unwrap();
        assert_eq!(
            (r.found(), r.imported(), r.failed()),
            (expected, expected, 0)
        );
        assert!(r.complete());
        let v = s.unlock(&s.guard().unwrap(), &pw).unwrap().0;
        for (label, attrs, value) in crate::testkit::KEYS {
            let e = v.entries.iter().find(|e| e.name == *label).unwrap();
            assert!(e.value.ct_eq(value), "{label}");
            for (k, v) in *attrs {
                assert_eq!(e.attrs().unwrap()[*k], *v);
            }
            assert!(e.service.as_ref().unwrap().created > 0);
        }
        let e = v
            .entries
            .iter()
            .find(|e| e.name == "Application key for org.example.Fresh");
        let e = e.unwrap();
        assert!(!fresh.is_empty() && e.value.ct_eq(&fresh));
        assert_eq!(e.attrs().unwrap()["app_id"], "org.example.Fresh");
        let again = commit(&s, &key, read(&source, &rings), &keyrings()).unwrap();
        assert_eq!((again.imported(), again.skipped()), (0, expected));
        // The way back: only what is new goes there, nothing is replaced.
        let before: usize = rings.iter().map(|r| r.items.len()).sum();
        assert!(!source.put_back(&rings, &v.entries[0]).unwrap());
        assert!(source
            .put_back(&rings, &entry("Later", &[("n", "1")], b"\x00new"))
            .unwrap());
        let rings = source.rings().unwrap();
        assert_eq!(
            rings.iter().map(|r| r.items.len()).sum::<usize>(),
            before + 1
        );
        // Going back once more adds no second copy.
        let later = entry("Later", &[("n", "1")], b"\x00new");
        assert!(!source.put_back(&rings, &later).unwrap());
        // GNOME Keyring has a newer one meanwhile. The older stays here, where
        // no program could take it for the current one.
        let mut older = entry("Later", &[("n", "1")], b"older");
        older.service.as_mut().unwrap().modified = 1;
        assert!(!source.put_back(&rings, &older).unwrap());
        // One that belongs to no program here is reported, never dropped.
        crate::testkit::portal_key("org.example.Unknown").unwrap();
        let r = commit(
            &s,
            &key,
            read(&source, &source.rings().unwrap()),
            &keyrings(),
        )
        .unwrap();
        assert_eq!((r.imported(), r.failed(), r.complete()), (1, 1, false));
    }
}
