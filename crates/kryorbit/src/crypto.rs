// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! libsodium primitives and the byte format of secrets in the vault.
use crate::vault::{Error, Result};
use orbit_auth::Secret;
use ring::digest;
use std::ptr;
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

pub const NONCE: usize = 24;
pub const TAG: usize = 16;
pub const SALT: usize = 16;

/// A symmetric key that is wiped when dropped.
pub type Key32 = Zeroizing<[u8; 32]>;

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

/// Argon2id with 3 passes over 128 MiB.
pub fn derive(password: &Secret, salt: &[u8]) -> Result<Key32> {
    if salt.len() != SALT || password.is_empty() {
        return Err(Error::Auth);
    }
    let _ = random::<1>()?;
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

/// Ciphertext and tag of `data`. `ad` is authenticated, not encrypted.
pub fn seal(key: &[u8; 32], nonce: &[u8; NONCE], ad: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; data.len() + TAG];
    // SAFETY: the slices do not overlap. The output includes room for the 16-byte tag.
    let rc = unsafe {
        crypto_aead_xchacha20poly1305_ietf_encrypt(
            out.as_mut_ptr(),
            ptr::null_mut(),
            data.as_ptr(),
            data.len() as u64,
            ad.as_ptr(),
            ad.len() as u64,
            ptr::null(),
            nonce.as_ptr(),
            key.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(Error::Storage);
    }
    Ok(out)
}

pub fn open(
    key: &[u8; 32],
    nonce: &[u8; NONCE],
    ad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let n = sealed.len().checked_sub(TAG).ok_or(Error::Invalid)?;
    let mut out = Zeroizing::new(vec![0; n]);
    // SAFETY: the subtraction above leaves a full tag and exactly n output bytes.
    let rc = unsafe {
        crypto_aead_xchacha20poly1305_ietf_decrypt(
            out.as_mut_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            sealed.as_ptr(),
            sealed.len() as u64,
            ad.as_ptr(),
            ad.len() as u64,
            nonce.as_ptr(),
            key.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(Error::Auth);
    }
    Ok(out)
}

pub fn hash(data: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, data).as_ref().to_vec()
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

/// A random name for entries, apps and files; fits a D-Bus object path.
pub fn id() -> Result<String> {
    Ok(base32(&random::<20>()?[..]).to_ascii_lowercase())
}
pub fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
}

/// Largest single value. GNOME Keyring has no limit; tokens and JSON
/// credentials of real programs stay far below this.
pub const MAX_VALUE: usize = 256 * 1024;

/// The array form of `orbit_auth::secret::bytes` without its 1024-byte limit,
/// which belongs to password prompts. Files of older versions read the same.
pub mod value {
    use super::MAX_VALUE;
    use orbit_auth::Secret;
    use serde::{
        de::{SeqAccess, Visitor},
        Deserializer, Serializer,
    };
    pub fn serialize<S: Serializer>(v: &Secret, s: S) -> Result<S::Ok, S::Error> {
        orbit_auth::secret::bytes::serialize(v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Secret, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Secret;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array of bytes")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Secret, A::Error> {
                let mut out = Secret::with_capacity(64);
                while let Some(b) = seq.next_element::<u8>()? {
                    if out.len() >= MAX_VALUE {
                        return Err(serde::de::Error::custom("secret too long"));
                    }
                    out.push(b);
                }
                Ok(out)
            }
        }
        d.deserialize_seq(V)
    }
}
