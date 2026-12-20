// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Versioned local vault. No network, command line passwords or plaintext file.
use orbit_auth::Secret;
use ring::{digest, hmac};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

#[link(name = "libsodium.so.23", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn sodium_init() -> i32;
    fn randombytes_buf(buf: *mut libc::c_void, len: usize);
    fn crypto_pwhash_alg_argon2id13() -> i32;
    fn crypto_pwhash(
        out: *mut u8,
        len: u64,
        pw: *const u8,
        n: u64,
        salt: *const u8,
        ops: u64,
        mem: usize,
        alg: i32,
    ) -> i32;
    fn crypto_aead_xchacha20poly1305_ietf_encrypt(
        c: *mut u8,
        clen: *mut u64,
        m: *const u8,
        mlen: u64,
        ad: *const u8,
        adlen: u64,
        nsec: *const u8,
        nonce: *const u8,
        key: *const u8,
    ) -> i32;
    fn crypto_aead_xchacha20poly1305_ietf_decrypt(
        m: *mut u8,
        mlen: *mut u64,
        nsec: *mut u8,
        c: *const u8,
        clen: u64,
        ad: *const u8,
        adlen: u64,
        nonce: *const u8,
        key: *const u8,
    ) -> i32;
}
pub const MAX: usize = 128;
const MAGIC: &[u8; 8] = b"KRYORB01";
const HEADER: usize = 8 + 16 + 24;
const LIMIT: usize = 2 * 1024 * 1024;
#[derive(Debug, PartialEq)]
pub enum Error {
    Storage,
    Auth,
    Invalid,
    Replay,
    Changed,
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

pub fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>> {
    let mut b = Zeroizing::new([0; N]);
    // SAFETY: libsodium initialization is idempotent and the array has N writable bytes.
    unsafe {
        if sodium_init() < 0 {
            return Err(Error::Storage);
        }
        randombytes_buf(b.as_mut_ptr().cast(), N);
    }
    Ok(b)
}
fn derive(password: &Secret, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    if salt.len() != 16 || password.is_empty() {
        return Err(Error::Auth);
    }
    let mut key = Zeroizing::new([0; 32]);
    // SAFETY: output, password and fixed-length salt are valid for these lengths.
    let rc = unsafe {
        crypto_pwhash(
            key.as_mut_ptr(),
            32,
            password.expose().as_ptr(),
            password.len() as u64,
            salt.as_ptr(),
            3,
            128 * 1024 * 1024,
            crypto_pwhash_alg_argon2id13(),
        )
    };
    if rc != 0 {
        return Err(Error::Storage);
    }
    Ok(key)
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    #[serde(with = "orbit_auth::secret::bytes")]
    pub value: Secret,
    pub program: Option<crate::launch::Program>,
    #[serde(default)]
    pub service: Option<crate::provider::Metadata>,
    #[serde(default)]
    pub automatic: Option<String>,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Vault {
    pub entries: Vec<Entry>,
    #[serde(with = "orbit_auth::secret::bytes")]
    pub seed: Secret,
    pub last: u64,
    pub recovery: Vec<u8>,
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
pub fn base32(bytes: &[u8]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity((bytes.len() * 8).div_ceil(5)));
    let mut bits = 0;
    let mut acc = 0u32;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[((acc >> bits) & 31) as usize],
            ));
        }
    }
    if bits != 0 {
        out.push(char::from(
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[((acc << (5 - bits)) & 31) as usize],
        ));
    }
    out
}
pub fn hash(data: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, data).as_ref().to_vec()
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
        Err(Error::Auth)
    }
    pub fn disable(&mut self) {
        self.seed.clear();
        self.recovery.clear();
        self.last = 0;
    }
}
pub struct Store {
    pub(crate) dir: PathBuf,
    _lock: File,
}
impl Store {
    pub fn open(dir: PathBuf) -> Result<Self> {
        let _ = random::<1>()?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let info = dir.symlink_metadata()?;
        // SAFETY: geteuid has no preconditions.
        if !info.is_dir() || info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
            return Err(Error::Storage);
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .write(true)
            .open(dir.join("lock"))?;
        lock.try_lock().map_err(|_| Error::Storage)?;
        Ok(Self { dir, _lock: lock })
    }
    pub fn exists(&self) -> Result<bool> {
        Ok(self.dir.join("vault").try_exists()?)
    }
    pub fn load(&self, pw: &Secret) -> Result<Vault> {
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join("vault"))?;
        let m = f.metadata()?;
        if !m.is_file() || m.mode() & 0o077 != 0 {
            return Err(Error::Storage);
        }
        let mut raw = Vec::new();
        f.take((LIMIT + HEADER + 17) as u64).read_to_end(&mut raw)?;
        if !raw.starts_with(MAGIC) || !(HEADER + 16..=LIMIT + HEADER + 16).contains(&raw.len()) {
            return Err(Error::Invalid);
        }
        let k = derive(pw, &raw[8..24])?;
        let c = &raw[HEADER..];
        let mut data = Zeroizing::new(vec![0; c.len() - 16]);
        // SAFETY: the length guard leaves a 24-byte nonce, a full tag and c.len()-16 output bytes.
        let rc = unsafe {
            crypto_aead_xchacha20poly1305_ietf_decrypt(
                data.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                c.as_ptr(),
                c.len() as u64,
                raw.as_ptr(),
                HEADER as u64,
                raw[24..].as_ptr(),
                k.as_ptr(),
            )
        };
        if rc != 0 {
            return Err(Error::Auth);
        }
        serde_json::from_slice(&data).map_err(|_| Error::Invalid)
    }
    pub fn save(&self, v: &Vault, pw: &Secret, first: bool) -> Result<()> {
        if v.entries.len() > MAX || first == self.exists()? {
            return Err(Error::Changed);
        }
        let mut data = Zeroizing::new(Vec::with_capacity(LIMIT));
        serde_json::to_writer(&mut *data, v).map_err(|_| Error::Invalid)?;
        if data.len() > LIMIT {
            return Err(Error::Invalid);
        }
        let mut raw = vec![0; HEADER + data.len() + 16];
        raw[..8].copy_from_slice(MAGIC);
        raw[8..HEADER].copy_from_slice(&random::<40>()?[..]);
        let k = derive(pw, &raw[8..24])?;
        let (head, c) = raw.split_at_mut(HEADER);
        // SAFETY: the slices do not overlap. The output includes room for the 16-byte tag.
        let rc = unsafe {
            crypto_aead_xchacha20poly1305_ietf_encrypt(
                c.as_mut_ptr(),
                ptr::null_mut(),
                data.as_ptr(),
                data.len() as u64,
                head.as_ptr(),
                HEADER as u64,
                ptr::null(),
                head[24..].as_ptr(),
                k.as_ptr(),
            )
        };
        if rc != 0 {
            return Err(Error::Storage);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&raw)?;
        tmp.as_file().sync_all()?;
        let path = self.dir.join("vault");
        if first {
            tmp.persist_noclobber(path)
        } else {
            tmp.persist(path)
        }
        .map_err(|_| Error::Storage)?;
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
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
        assert_eq!(v.verify(&Secret::from("000000"), 1), Err(Error::Auth));
        v.verify(&otp, 1).unwrap();
        assert_eq!(v.verify(&otp, 2), Err(Error::Replay));
        v.verify(&Secret::from("backup"), 2).unwrap();
        assert!(v.seed.is_empty() && v.recovery.is_empty());
    }
    #[test]
    fn private_authenticated_storage() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("test");
        let s = Store::open(dir.clone()).unwrap();
        assert!(Store::open(dir.clone()).is_err());
        let pw = Secret::from("fixture master password");
        let mut v = Vault::default();
        v.entries.push(Entry {
            name: "label-for-test".into(),
            value: Secret::from("value-for-test"),
            program: None,
            service: None,
            automatic: None,
        });
        s.save(&v, &pw, true).unwrap();
        assert!(s.save(&v, &pw, true).is_err());
        let path = dir.join("vault");
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(8).any(|w| w == b"for-test"));
        assert!(s.load(&pw).unwrap().entries[0]
            .value
            .ct_eq(b"value-for-test"));
        let new = Secret::from("second fixture password");
        s.save(&v, &new, false).unwrap();
        assert!(matches!(s.load(&pw), Err(Error::Auth)));
        assert!(s.load(&new).is_ok());
        let mut bytes = std::fs::read(&path).unwrap();
        assert_ne!(&raw[8..HEADER], &bytes[8..HEADER]);
        bytes[HEADER] ^= 1;
        std::fs::write(path, bytes).unwrap();
        assert!(matches!(s.load(&new), Err(Error::Auth)));
    }
}
