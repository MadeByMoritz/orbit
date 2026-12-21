// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Local storage. No network, command line passwords or plaintext values.
//!
//! - `vault`: everything that needs the master password: the collected keys,
//!   the second factor and one random key per application.
//! - `apps/<id>`: the keys of one application, sealed with its own key. The
//!   service opens it without ever holding the master password, and opening
//!   one application gives nothing about another.
//! - `index`: which application owns items with which attributes, as salted
//!   hashes. Lets the service answer "locked" instead of "not there", which
//!   programs take as a reason to make a new key.
//!
//! Several processes work on these files. Every change happens under a lock
//! and starts from what is on disk.
use crate::{
    crypto::{self, base32, hash, Key32, NONCE, SALT, TAG},
    identity::Identity,
    launch::Program,
    provider::Metadata,
};
use orbit_auth::Secret;
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub use crate::crypto::MAX_VALUE;
pub const MAX: usize = 4096;
/// Readable since the first version.
const MAGIC_1: &[u8; 8] = b"KRYORB01";
/// With applications. Older programs refuse it instead of dropping them.
const MAGIC_2: &[u8; 8] = b"KRYORB02";
const BOX: &[u8; 8] = b"KRYBOX01";
const HEADER: usize = 8 + SALT + NONCE;
const LIMIT: usize = 32 * 1024 * 1024;
/// Replaced and deleted values an application box keeps.
const KEEP: usize = 64;
const KEEP_SAME: usize = 5;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Error {
    Storage,
    Auth,
    /// The second factor is wrong, the password was right.
    Code,
    Invalid,
    Replay,
    Changed,
    Busy,
    Full,
    Script,
    Seal,
    /// No other keyring to read from.
    Missing,
    Cancelled,
    /// The other keyring gave no or no useful answer.
    Source,
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(with = "crypto::value")]
    pub value: Secret,
    pub program: Option<Program>,
    #[serde(default)]
    pub service: Option<Metadata>,
    #[serde(default)]
    pub automatic: Option<String>,
}
impl Entry {
    /// A copy for another place. Written out because secrets have no `Clone`.
    pub fn copy(&self) -> Self {
        Self {
            id: self.id.clone(),
            name: self.name.clone(),
            value: Secret::from_bytes(self.value.expose()),
            program: None,
            service: self.service.clone(),
            automatic: None,
        }
    }
    pub fn attrs(&self) -> Option<&HashMap<String, String>> {
        self.service.as_ref().map(|m| &m.attrs)
    }
    pub fn modified(&self) -> u64 {
        self.service.as_ref().map_or(0, |m| m.modified)
    }
    /// Whether both describe the same thing. GNOME Keyring adds this schema
    /// to everything a program stored without one.
    pub fn alike(a: &HashMap<String, String>, b: &HashMap<String, String>) -> bool {
        let real = |a: &HashMap<String, String>, b: &HashMap<String, String>| {
            a.iter().all(|(k, v)| {
                b.get(k) == Some(v)
                    || (k == "xdg:schema"
                        && v == "org.freedesktop.Secret.Generic"
                        && !b.contains_key(k))
            })
        };
        real(a, b) && real(b, a)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// Master password once per session.
    Password,
    /// Master password and a current code.
    Code,
    /// No question. The key of the application is sealed for the account.
    Always,
}

#[derive(Serialize, Deserialize)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub identity: Identity,
    pub policy: Policy,
    #[serde(with = "crypto::value")]
    pub key: Secret,
    /// Set while the box moves to a new key.
    #[serde(with = "crypto::value", default)]
    pub previous: Secret,
    /// Collected keys the user said do not belong to it.
    #[serde(default)]
    pub hidden: Vec<String>,
}
impl Application {
    pub fn new(name: &str, identity: Identity, policy: Policy) -> Result<Self> {
        Ok(Self {
            id: crypto::id()?,
            name: name.to_owned(),
            identity,
            policy,
            key: Secret::from_bytes(&crypto::random::<32>()?[..]),
            previous: Secret::new(),
            hidden: vec![],
        })
    }
    pub fn key(&self) -> Result<Key32> {
        as_key(&self.key)
    }
}
pub fn as_key(s: &Secret) -> Result<Key32> {
    let mut key = Zeroizing::new([0; 32]);
    if s.len() != 32 {
        return Err(Error::Invalid);
    }
    key.copy_from_slice(s.expose());
    Ok(key)
}

#[derive(Default, Serialize, Deserialize)]
pub struct Vault {
    pub entries: Vec<Entry>,
    #[serde(with = "crypto::value")]
    pub seed: Secret,
    pub last: u64,
    pub recovery: Vec<u8>,
    #[serde(default)]
    pub apps: Vec<Application>,
    #[serde(default)]
    pub report: Option<crate::migrate::Report>,
}
pub fn step() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_secs()
        / 30)
}
pub fn code(seed: &Secret, step: u64) -> Secret {
    // RFC 6238, default SHA-1 profile used by authenticator apps.
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, seed.expose());
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let data = tag.as_ref();
    let i = usize::from(data[19] & 15);
    let n = u32::from_be_bytes([data[i] & 127, data[i + 1], data[i + 2], data[i + 3]]);
    Secret::from_string(format!("{:06}", n % 1_000_000))
}
impl Vault {
    pub fn verify(&mut self, answer: &Secret, now: u64) -> Result<()> {
        if self.seed.is_empty() {
            return Ok(());
        }
        if !self.recovery.is_empty()
            && Secret::from_bytes(&self.recovery).ct_eq(&hash(answer.expose()))
        {
            self.disable();
            return Ok(());
        }
        for n in [now, now.saturating_sub(1), now.saturating_add(1)] {
            if code(&self.seed, n).ct_eq(answer.expose()) {
                if n <= self.last {
                    return Err(Error::Replay);
                }
                self.last = n;
                return Ok(());
            }
        }
        Err(Error::Code)
    }
    pub fn disable(&mut self) {
        self.seed.clear();
        self.recovery.clear();
        self.last = 0;
    }
    pub fn two(&self) -> bool {
        !self.seed.is_empty()
    }
    pub fn app(&self, id: &str) -> Option<&Application> {
        self.apps.iter().find(|a| a.id == id)
    }
    /// Older versions had no IDs and named portal keys in a field of their own.
    fn normalize(&mut self) {
        // Names could repeat, IDs must not: deleting one would delete both.
        let mut seen = HashSet::new();
        for e in &mut self.entries {
            if !crypto::valid_id(&e.id) || !seen.insert(e.id.clone()) {
                e.id.clear();
            }
        }
        for e in &mut self.entries {
            let mut n = 0u32;
            while e.id.is_empty() {
                let mut seed = [b"kryorbit entry\0", e.name.as_bytes()].concat();
                if n > 0 {
                    seed.push(0);
                    seed.extend_from_slice(&n.to_be_bytes());
                }
                let id = base32(&hash(&seed)[..20]).to_ascii_lowercase();
                if seen.insert(id.clone()) {
                    e.id = id;
                }
                n += 1;
            }
            if let Some(m) = &mut e.service {
                if let Some(id) = m.portal.take() {
                    m.attrs.entry("app_id".into()).or_insert(id);
                    m.attrs
                        .entry("xdg:schema".into())
                        .or_insert_with(|| crate::provider::PORTAL_SCHEMA.into());
                }
            }
        }
    }
}

/// The keys of one application.
#[derive(Default, Serialize, Deserialize)]
pub struct AppBox {
    pub items: Vec<Entry>,
    #[serde(default)]
    pub old: Vec<Old>,
}
/// A value that was replaced or deleted.
#[derive(Serialize, Deserialize)]
pub struct Old {
    pub at: u64,
    pub entry: Entry,
}
impl AppBox {
    /// Nothing leaves without a trace: a program that could not read its key
    /// may write a new one over it.
    pub fn retire(&mut self, entry: Entry) {
        // Tokens that change every hour must not push out everything else.
        let same = |o: &&mut Old| o.entry.attrs() == entry.attrs();
        if self.old.iter_mut().filter(same).count() >= KEEP_SAME {
            if let Some(i) = self
                .old
                .iter()
                .position(|o| o.entry.attrs() == entry.attrs())
            {
                self.old.remove(i);
            }
        }
        self.old.push(Old { at: now(), entry });
        let extra = self.old.len().saturating_sub(KEEP);
        self.old.drain(..extra);
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Index {
    salt: Vec<u8>,
    /// The vault asks for a second factor.
    pub two: bool,
    pub apps: Vec<IndexApp>,
    items: Vec<IndexItem>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct IndexApp {
    pub id: String,
    pub name: String,
    pub identity: Identity,
    pub policy: Policy,
    pub hidden: Vec<String>,
    /// Its box could not be read when the index was made.
    #[serde(default)]
    pub broken: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct IndexItem {
    app: Option<String>,
    id: String,
    tags: Vec<String>,
}
impl Index {
    fn tag(&self, key: &str, value: &str) -> String {
        let mut data = Zeroizing::new(self.salt.clone());
        data.extend_from_slice(&(key.len() as u64).to_be_bytes());
        data.extend_from_slice(key.as_bytes());
        data.extend_from_slice(value.as_bytes());
        base32(&hash(&data)[..15]).to_string()
    }
    fn set(&mut self, app: Option<&str>, entries: &[Entry]) {
        self.items.retain(|i| i.app.as_deref() != app);
        // The newest first, as programs often take the first one.
        let mut entries: Vec<_> = entries.iter().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.modified()));
        for e in entries {
            let Some(attrs) = e.attrs() else { continue };
            let mut tags: Vec<_> = attrs.iter().map(|(k, v)| self.tag(k, v)).collect();
            tags.sort_unstable();
            self.items.push(IndexItem {
                app: app.map(str::to_owned),
                id: e.id.clone(),
                tags,
            });
        }
    }
    /// Items with all of `attrs`; `None` looks at the collected keys.
    pub fn find(&self, app: Option<&str>, attrs: &HashMap<String, String>) -> Vec<String> {
        let wanted: Vec<_> = attrs.iter().map(|(k, v)| self.tag(k, v)).collect();
        self.items
            .iter()
            .filter(|i| i.app.as_deref() == app && wanted.iter().all(|t| i.tags.contains(t)))
            .map(|i| i.id.clone())
            .collect()
    }
    pub fn has(&self, app: Option<&str>, id: &str) -> bool {
        self.items
            .iter()
            .any(|i| i.app.as_deref() == app && i.id == id)
    }
    pub fn count(&self, app: Option<&str>) -> usize {
        self.items
            .iter()
            .filter(|i| i.app.as_deref() == app)
            .count()
    }
    pub fn app(&self, identity: &Identity) -> Option<&IndexApp> {
        self.apps.iter().find(|a| &a.identity == identity)
    }
    /// The application a program with a new identity belongs to: another
    /// version at the same place, or the owner of the wanted items if its
    /// program is gone. The user has to confirm it.
    pub fn successor(&self, identity: &Identity, items: &[String]) -> Option<&IndexApp> {
        let path = identity.path()?;
        self.apps
            .iter()
            .find(|a| a.identity.path() == Some(path))
            .or_else(|| {
                self.apps.iter().find(|a| {
                    items.iter().any(|i| self.has(Some(&a.id), i))
                        && a.identity.same_file_name(identity)
                        && a.identity.gone()
                })
            })
    }
    /// Items of applications `identity` may be a new version of.
    pub fn orphans(&self, identity: &Identity, attrs: &HashMap<String, String>) -> Vec<String> {
        self.apps
            .iter()
            .filter(|a| a.identity.same_file_name(identity) && a.identity.gone())
            .flat_map(|a| self.find(Some(&a.id), attrs))
            .collect()
    }
}

/// The derived key of the vault for the time it is open.
pub struct Key {
    salt: [u8; SALT],
    key: Key32,
}

/// Proof that this process may read and write right now.
pub struct Guard {
    _lock: File,
}
#[derive(Clone)]
pub struct Store {
    pub(crate) dir: PathBuf,
}
fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.len() > limit as u64 {
        return Err(Error::Storage);
    }
    let mut raw = Vec::new();
    f.take(limit as u64 + 1).read_to_end(&mut raw)?;
    Ok(raw)
}
/// Atomic and on disk when it returns.
pub(crate) fn write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or(Error::Storage)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|_| Error::Storage)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub(crate) fn private_dir(dir: &Path) -> Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let info = dir.symlink_metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !info.is_dir() || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
        return Err(Error::Storage);
    }
    Ok(())
}
/// Reserve enough, so no copy of a secret stays in a freed buffer.
fn json<T: Serialize>(v: &T, entries: usize, bytes: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut data = Zeroizing::new(Vec::with_capacity(8192 + entries * 1024 + bytes * 4));
    serde_json::to_writer(&mut *data, v).map_err(|_| Error::Invalid)?;
    if data.len() > LIMIT {
        return Err(Error::Full);
    }
    Ok(data)
}
fn bytes(entries: &[Entry]) -> usize {
    entries.iter().map(|e| e.value.len() + 256).sum()
}

impl Store {
    pub fn default_dir() -> PathBuf {
        orbit_xdg::BaseDirs::from_process()
            .data_home
            .join("kryorbit")
    }
    pub fn open(dir: PathBuf) -> Result<Self> {
        let _ = crypto::random::<1>()?;
        private_dir(&dir)?;
        Ok(Self { dir })
    }
    /// Waits for another Kryorbit process to finish what it is doing.
    pub fn guard(&self) -> Result<Guard> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .write(true)
            .open(self.dir.join("lock"))?;
        let end = Instant::now() + Duration::from_secs(10);
        while file.try_lock().is_err() {
            if Instant::now() > end {
                return Err(Error::Busy);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Guard { _lock: file })
    }
    fn vault(&self) -> PathBuf {
        self.dir.join("vault")
    }
    pub fn exists(&self) -> Result<bool> {
        Ok(self.vault().try_exists()?)
    }
    fn parse(&self, raw: &[u8], key: &[u8; 32]) -> Result<Vault> {
        let nonce = raw[8 + SALT..HEADER]
            .try_into()
            .map_err(|_| Error::Invalid)?;
        let data = crypto::open(key, nonce, &raw[..HEADER], &raw[HEADER..])?;
        let mut v: Vault = serde_json::from_slice(&data).map_err(|_| Error::Invalid)?;
        v.normalize();
        Ok(v)
    }
    fn raw(&self) -> Result<Vec<u8>> {
        let raw = read(&self.vault(), LIMIT + HEADER + TAG)?;
        if raw.len() < HEADER + TAG || !(raw.starts_with(MAGIC_1) || raw.starts_with(MAGIC_2)) {
            return Err(Error::Invalid);
        }
        Ok(raw)
    }
    pub fn unlock(&self, _: &Guard, pw: &Secret) -> Result<(Vault, Key)> {
        let raw = self.raw()?;
        let mut salt = [0; SALT];
        salt.copy_from_slice(&raw[8..8 + SALT]);
        let key = crypto::derive(pw, &salt)?;
        Ok((self.parse(&raw, &key)?, Key { salt, key }))
    }
    pub fn load(&self, _: &Guard, key: &Key) -> Result<Vault> {
        let raw = self.raw()?;
        // Another window changed the password.
        if raw[8..8 + SALT] != key.salt {
            return Err(Error::Changed);
        }
        self.parse(&raw, &key.key)
    }
    pub fn save(&self, g: &Guard, v: &Vault, key: &Key) -> Result<()> {
        if v.entries.len() > MAX {
            return Err(Error::Full);
        }
        let data = json(v, v.entries.len() + v.apps.len(), bytes(&v.entries) + 512)?;
        let mut raw = Vec::with_capacity(HEADER + data.len() + TAG);
        raw.extend_from_slice(MAGIC_2);
        raw.extend_from_slice(&key.salt);
        let nonce = crypto::random::<NONCE>()?;
        raw.extend_from_slice(&nonce[..]);
        let sealed = crypto::seal(&key.key, &nonce, &raw, &data)?;
        raw.extend_from_slice(&sealed);
        // Never replace a good file with one that cannot be read back.
        if crypto::open(&key.key, &nonce, &raw[..HEADER], &raw[HEADER..])?[..] != data[..] {
            return Err(Error::Storage);
        }
        self.keep_first_format()?;
        write(&self.vault(), &raw)?;
        self.reindex(g, v)
    }
    /// The last file older programs can read stays next to the new one.
    fn keep_first_format(&self) -> Result<()> {
        match self.raw() {
            Ok(old) if old.starts_with(MAGIC_1) => {
                let dir = self.dir.join("backup");
                private_dir(&dir)?;
                let path = dir.join("vault-before-1.1.8");
                if !path.try_exists()? {
                    write(&path, &old)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub fn create(&self, g: &Guard, v: &Vault, pw: &Secret) -> Result<Key> {
        if self.exists()? {
            return Err(Error::Changed);
        }
        self.rekey(g, v, pw)
    }
    /// Saves with a new password and salt.
    pub fn rekey(&self, g: &Guard, v: &Vault, pw: &Secret) -> Result<Key> {
        let mut salt = [0; SALT];
        salt.copy_from_slice(&crypto::random::<SALT>()?[..]);
        let key = Key {
            key: crypto::derive(pw, &salt)?,
            salt,
        };
        self.save(g, v, &key)?;
        Ok(key)
    }

    fn box_path(&self, app: &str) -> Result<PathBuf> {
        if !crypto::valid_id(app) {
            return Err(Error::Invalid);
        }
        Ok(self.dir.join("apps").join(app))
    }
    pub fn read_box(&self, _: &Guard, app: &str, key: &Key32) -> Result<AppBox> {
        let raw = read(&self.box_path(app)?, LIMIT + 8 + NONCE + TAG)?;
        if raw.len() < 8 + NONCE + TAG || !raw.starts_with(BOX) {
            return Err(Error::Invalid);
        }
        let ad = [&raw[..8], app.as_bytes()].concat();
        let nonce = raw[8..8 + NONCE].try_into().map_err(|_| Error::Invalid)?;
        let data = crypto::open(key, nonce, &ad, &raw[8 + NONCE..])?;
        serde_json::from_slice(&data).map_err(|_| Error::Invalid)
    }
    fn put_box(&self, app: &str, key: &Key32, b: &AppBox) -> Result<()> {
        if b.items.len() > MAX {
            return Err(Error::Full);
        }
        private_dir(&self.dir.join("apps"))?;
        let old: usize = b.old.iter().map(|o| o.entry.value.len() + 256).sum();
        let data = json(b, b.items.len() + b.old.len(), bytes(&b.items) + old)?;
        let nonce = crypto::random::<NONCE>()?;
        let ad = [&BOX[..], app.as_bytes()].concat();
        let sealed = crypto::seal(key, &nonce, &ad, &data)?;
        if crypto::open(key, &nonce, &ad, &sealed)?[..] != data[..] {
            return Err(Error::Storage);
        }
        write(
            &self.box_path(app)?,
            &[&BOX[..], &nonce[..], &sealed].concat(),
        )
    }
    /// For the service: it has the key of the application, not the vault.
    pub fn write_box(&self, _: &Guard, app: &str, key: &Key32, b: &AppBox) -> Result<()> {
        self.put_box(app, key, b)?;
        let mut index = self.index()?;
        index.set(Some(app), &b.items);
        self.put_index(&index)
    }
    /// The box of an application of the open vault, also in the middle of an
    /// interrupted key change.
    pub fn app_box(&self, g: &Guard, app: &Application) -> Result<AppBox> {
        if !self.box_path(&app.id)?.try_exists()? {
            return Ok(AppBox::default());
        }
        match self.read_box(g, &app.id, &app.key()?) {
            Err(Error::Auth) if !app.previous.is_empty() => {
                self.read_box(g, &app.id, &as_key(&app.previous)?)
            }
            other => other,
        }
    }
    pub fn save_app_box(&self, _: &Guard, app: &Application, b: &AppBox) -> Result<()> {
        self.put_box(&app.id, &app.key()?, b)
    }
    pub fn remove_box(&self, _: &Guard, app: &str) -> Result<()> {
        for path in [self.box_path(app)?, self.grant(app)?] {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
    /// The sealed key of an application that is not asked.
    pub fn grant(&self, app: &str) -> Result<PathBuf> {
        Ok(self.box_path(app)?.with_extension("grant"))
    }
    pub fn read_grant(&self, app: &str) -> Result<Key32> {
        let raw = read(&self.grant(app)?, 65536)?;
        let plain = crate::sealed::open(&format!("app-{app}"), &raw)?;
        as_key(&Secret::from_bytes(&plain))
    }
    pub fn write_grant(&self, _: &Guard, app: &Application) -> Result<()> {
        private_dir(&self.dir.join("apps"))?;
        let name = format!("app-{}", app.id);
        let raw = crate::sealed::seal(&name, app.key.expose())?;
        if crate::sealed::open(&name, &raw)?[..] != *app.key.expose() {
            return Err(Error::Seal);
        }
        write(&self.grant(&app.id)?, &raw)
    }
    pub fn drop_grant(&self, _: &Guard, app: &str) -> Result<()> {
        match std::fs::remove_file(self.grant(app)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Without a vault there is nothing to know. With one, a missing or
    /// broken index is an error: "no such key" would be a dangerous guess.
    pub fn index(&self) -> Result<Index> {
        let path = self.dir.join("index");
        if !path.try_exists()? && !self.exists()? {
            return Ok(Index::default());
        }
        serde_json::from_slice(&read(&path, LIMIT)?).map_err(|_| Error::Invalid)
    }
    /// Differs after every change of the vault.
    pub fn stamp(&self) -> Option<(u64, SystemTime)> {
        let m = std::fs::metadata(self.dir.join("index")).ok()?;
        Some((m.ino(), m.modified().ok()?))
    }
    fn put_index(&self, index: &Index) -> Result<()> {
        write(
            &self.dir.join("index"),
            &serde_json::to_vec(index).map_err(|_| Error::Invalid)?,
        )
    }
    pub fn reindex(&self, g: &Guard, v: &Vault) -> Result<()> {
        self.put_index(&self.describe(g, v)?)
    }
    /// The vault and its index are two files. After a crash between them the
    /// index would go on hiding keys.
    pub fn refresh(&self, g: &Guard, v: &Vault) -> Result<()> {
        let index = self.describe(g, v)?;
        let new = serde_json::to_vec(&index).map_err(|_| Error::Invalid)?;
        match read(&self.dir.join("index"), LIMIT) {
            Ok(old) if old == new => Ok(()),
            _ => self.put_index(&index),
        }
    }
    fn describe(&self, g: &Guard, v: &Vault) -> Result<Index> {
        let old = self.index().ok().filter(|i| i.salt.len() == 16);
        let mut index = Index {
            salt: match &old {
                Some(i) => i.salt.clone(),
                None => crypto::random::<16>()?.to_vec(),
            },
            two: v.two(),
            apps: vec![],
            items: vec![],
        };
        index.set(None, &v.entries);
        for a in &v.apps {
            // One damaged file must not take the other applications along.
            let read = self.app_box(g, a);
            match (&read, &old) {
                (Ok(b), _) => index.set(Some(&a.id), &b.items),
                (Err(_), Some(old)) => index.items.extend(
                    old.items
                        .iter()
                        .filter(|i| i.app.as_ref() == Some(&a.id))
                        .cloned(),
                ),
                _ => {}
            }
            index.apps.push(IndexApp {
                id: a.id.clone(),
                name: a.name.clone(),
                identity: a.identity.clone(),
                policy: a.policy,
                hidden: a.hidden.clone(),
                broken: read.is_err(),
            });
        }
        Ok(index)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub mod tests {
    use super::*;
    pub fn entry(name: &str, attrs: &[(&str, &str)], value: &[u8]) -> Entry {
        Entry {
            id: crypto::id().unwrap(),
            name: name.into(),
            value: Secret::from_bytes(value),
            program: None,
            service: Some(Metadata {
                attrs: attrs
                    .iter()
                    .map(|(k, v)| ((*k).into(), (*v).into()))
                    .collect(),
                mime: "text/plain".into(),
                ..Default::default()
            }),
            automatic: None,
        }
    }
    pub fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("test")).unwrap();
        (d, s)
    }
    #[test]
    fn otp_and_recovery() {
        let mut v = Vault {
            seed: Secret::from("12345678901234567890"),
            recovery: hash(b"backup"),
            ..Default::default()
        };
        assert_eq!(base32(b"foobar").as_str(), "MZXW6YTBOI");
        let otp = Secret::from("287082");
        assert!(code(&v.seed, 1).ct_eq(otp.expose()));
        assert_eq!(v.verify(&Secret::from("000000"), 1), Err(Error::Code));
        v.verify(&otp, 1).unwrap();
        assert_eq!(v.verify(&otp, 2), Err(Error::Replay));
        v.verify(&Secret::from("backup"), 2).unwrap();
        assert!(v.seed.is_empty() && v.recovery.is_empty());
    }
    #[test]
    fn private_authenticated_storage() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let mut v = Vault::default();
        // Larger than any password prompt and not text.
        let big: Vec<u8> = (0..5000u32).map(|n| (n % 251) as u8).collect();
        v.entries.push(entry(
            "label-for-test",
            &[("user", "attr-for-test")],
            b"value-for-test",
        ));
        v.entries.push(entry("", &[], &big));
        v.entries.push(entry("empty", &[], b""));
        let g = s.guard().unwrap();
        let key = s.create(&g, &v, &pw).unwrap();
        assert!(s.create(&g, &v, &pw).is_err());
        for file in ["vault", "index"] {
            let path = s.dir.join(file);
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            let raw = std::fs::read(&path).unwrap();
            assert!(!raw.windows(8).any(|w| w == b"for-test"), "{file}");
        }
        let (read, _) = s.unlock(&g, &pw).unwrap();
        assert!(read.entries[0].value.ct_eq(b"value-for-test"));
        assert!(read.entries[1].value.ct_eq(&big));
        assert!(read.entries[2].value.is_empty());
        let new = Secret::from("second fixture password");
        let next = s.rekey(&g, &v, &new).unwrap();
        assert!(matches!(s.unlock(&g, &pw), Err(Error::Auth)));
        assert!(matches!(s.load(&g, &key), Err(Error::Changed)));
        assert!(s.load(&g, &next).is_ok());
        let path = s.dir.join("vault");
        let mut raw = std::fs::read(&path).unwrap();
        raw[HEADER] ^= 1;
        std::fs::write(path, raw).unwrap();
        assert!(matches!(s.unlock(&g, &new), Err(Error::Auth)));
    }
    /// Written by Kryorbit 1.1.7: no IDs, no applications, KRYORB01.
    #[test]
    fn older_vaults_survive_the_update() {
        let (_d, s) = store();
        let pw = Secret::from("fixture master password");
        let old = br#"{"entries":[{"name":"One","value":[111,110,101],"program":null,"service":{"portal":"org.example.App","attrs":{},"mime":"text/plain"},"automatic":null},{"name":"Two","value":[50],"program":null}],"seed":[49,50],"last":7,"recovery":[1,2]}"#;
        let salt = [7; SALT];
        let nonce = [9; NONCE];
        let head = [&MAGIC_1[..], &salt, &nonce].concat();
        let key = crypto::derive(&pw, &salt).unwrap();
        let raw = [&head[..], &crypto::seal(&key, &nonce, &head, old).unwrap()].concat();
        write(&s.dir.join("vault"), &raw).unwrap();
        // Not indexed yet: say so instead of "nothing there".
        assert!(s.index().is_err());
        let g = s.guard().unwrap();
        let (v, key) = s.unlock(&g, &pw).unwrap();
        assert_eq!((v.entries.len(), v.last, v.two()), (2, 7, true));
        assert_eq!(v.entries[0].attrs().unwrap()["app_id"], "org.example.App");
        let ids: Vec<_> = v.entries.iter().map(|e| e.id.clone()).collect();
        assert!(ids[0] != ids[1] && ids.iter().all(|i| crypto::valid_id(i)));
        assert_eq!(s.load(&g, &key).unwrap().entries[0].id, ids[0]);
        s.save(&g, &v, &key).unwrap();
        assert!(std::fs::read(s.dir.join("vault"))
            .unwrap()
            .starts_with(MAGIC_2));
        assert_eq!(
            std::fs::read(s.dir.join("backup/vault-before-1.1.8")).unwrap(),
            raw
        );
        let again = s.load(&g, &key).unwrap();
        assert!(again.entries[0].value.ct_eq(b"one") && again.entries[1].value.ct_eq(b"2"));
        assert_eq!(again.seed.expose(), b"12");
        assert!(s.index().is_ok());
    }
    #[test]
    fn a_schema_nobody_chose_makes_no_difference() {
        let map = |list: &[(&str, &str)]| {
            let list = list.iter().map(|(k, v)| ((*k).into(), (*v).into()));
            list.collect::<HashMap<String, String>>()
        };
        let plain = map(&[("n", "1")]);
        let generic = map(&[("n", "1"), ("xdg:schema", "org.freedesktop.Secret.Generic")]);
        let own = map(&[("n", "1"), ("xdg:schema", "org.example.Mail")]);
        assert!(Entry::alike(&plain, &generic) && Entry::alike(&generic, &plain));
        assert!(!Entry::alike(&plain, &own) && !Entry::alike(&generic, &own));
        assert!(!Entry::alike(&map(&[]), &plain) && Entry::alike(&own, &own));
    }
    /// Its service did not look for names that were taken.
    #[test]
    fn equal_names_get_ids_of_their_own() {
        let mut v = Vault::default();
        for (name, id) in [("A", ""), ("A", ""), ("B", ""), ("A", "")] {
            let mut e = entry(name, &[], name.as_bytes());
            e.id = id.into();
            v.entries.push(e);
        }
        v.normalize();
        let ids = |v: &Vault| v.entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        let first = ids(&v);
        assert_eq!(first.iter().collect::<HashSet<_>>().len(), 4);
        v.normalize();
        assert_eq!(ids(&v), first);
        // Stored by an earlier build with the same one twice.
        v.entries[3].id.clone_from(&first[0]);
        v.normalize();
        assert_eq!(ids(&v), first);
    }
    #[test]
    fn applications_are_sealed_apart() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let mut v = Vault::default();
        for (name, path) in [("A", "/usr/bin/true"), ("B", "/usr/bin/false")] {
            let app =
                Application::new(name, Identity::System(path.into()), Policy::Password).unwrap();
            let mut b = AppBox::default();
            b.items
                .push(entry(name, &[("application", name)], name.as_bytes()));
            s.save_app_box(&g, &app, &b).unwrap();
            v.apps.push(app);
        }
        let pw = Secret::from("fixture master password");
        s.create(&g, &v, &pw).unwrap();
        let (a, b) = (&v.apps[0], &v.apps[1]);
        assert!(s.read_box(&g, &a.id, &a.key().unwrap()).unwrap().items[0]
            .value
            .ct_eq(b"A"));
        assert_eq!(
            s.read_box(&g, &b.id, &a.key().unwrap()).err(),
            Some(Error::Auth)
        );
        // A box moved to another name is refused as well.
        std::fs::copy(
            s.dir.join("apps").join(&a.id),
            s.dir.join("apps").join(&b.id),
        )
        .unwrap();
        assert_eq!(
            s.read_box(&g, &b.id, &a.key().unwrap()).err(),
            Some(Error::Auth)
        );
        let index = s.index().unwrap();
        let query = HashMap::from([("application".to_owned(), "A".to_owned())]);
        assert_eq!(index.find(Some(&a.id), &query).len(), 1);
        assert!(index.find(Some(&b.id), &query).is_empty() && index.find(None, &query).is_empty());
    }
    #[test]
    fn an_interrupted_key_change_loses_nothing() {
        let (_d, s) = store();
        let g = s.guard().unwrap();
        let mut app = Application::new(
            "A",
            Identity::System("/usr/bin/true".into()),
            Policy::Always,
        )
        .unwrap();
        let mut b = AppBox::default();
        b.items.push(entry("A", &[], b"kept"));
        s.save_app_box(&g, &app, &b).unwrap();
        app.previous = std::mem::replace(
            &mut app.key,
            Secret::from_bytes(&crypto::random::<32>().unwrap()[..]),
        );
        assert!(s.app_box(&g, &app).unwrap().items[0].value.ct_eq(b"kept"));
    }
}
