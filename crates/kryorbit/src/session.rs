// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Encryption of values on the bus as the Secret Service specification has
//! it: Diffie-Hellman in RFC 2409 group 2, HKDF-SHA256, AES-128-CBC. The
//! group is weak by today's measure but the only one clients speak. It keeps
//! values out of bus logs; whoever controls the bus is not kept out.
use crate::{
    crypto::random,
    vault::{Error, Result, MAX_VALUE},
};
use aes::{
    cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit},
    Aes128,
};
use num_bigint::BigUint;
use ring::hkdf;
use zeroize::Zeroizing;

pub const PLAIN: &str = "plain";
pub const DH: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";
const SIZE: usize = 128;
const BLOCK: usize = 16;
const PRIME: &[u8] = b"FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245\
E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE6\
49286651ECE65381FFFFFFFFFFFFFFFF";

/// How values travel: as they are, or encrypted with the session key.
#[derive(Default)]
pub enum Wire {
    #[default]
    Plain,
    Aes(Zeroizing<[u8; BLOCK]>),
}
fn pad(n: &BigUint) -> Zeroizing<Vec<u8>> {
    let raw = Zeroizing::new(n.to_bytes_be());
    let mut out = Zeroizing::new(vec![0; SIZE.saturating_sub(raw.len())]);
    out.reserve_exact(raw.len());
    out.extend_from_slice(&raw);
    out
}
/// Our half of the exchange.
pub struct Half {
    secret: BigUint,
    prime: BigUint,
    pub public: Vec<u8>,
}
impl Half {
    pub fn new() -> Result<Self> {
        let prime = BigUint::parse_bytes(PRIME, 16).ok_or(Error::Invalid)?;
        let secret = BigUint::from_bytes_be(&random::<SIZE>()?[..]) % (&prime - 3u8) + 2u8;
        let public = pad(&BigUint::from(2u8).modpow(&secret, &prime)).to_vec();
        Ok(Self {
            secret,
            prime,
            public,
        })
    }
    pub fn finish(self, peer: &[u8]) -> Result<Wire> {
        let peer = BigUint::from_bytes_be(peer);
        if peer < BigUint::from(2u8) || peer > &self.prime - 2u8 {
            return Err(Error::Invalid);
        }
        let shared = pad(&peer.modpow(&self.secret, &self.prime));
        struct Len;
        impl hkdf::KeyType for Len {
            fn len(&self) -> usize {
                BLOCK
            }
        }
        let mut key = Zeroizing::new([0; BLOCK]);
        hkdf::Salt::new(hkdf::HKDF_SHA256, &[])
            .extract(&shared)
            .expand(&[], Len)
            .and_then(|okm| okm.fill(&mut key[..]))
            .map_err(|_| Error::Invalid)?;
        Ok(Wire::Aes(key))
    }
}
impl Wire {
    /// The parameters and value fields of a secret.
    pub fn seal(&self, value: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let Self::Aes(key) = self else {
            return Ok((vec![], value.to_vec()));
        };
        let iv = random::<BLOCK>()?;
        let fill = BLOCK - value.len() % BLOCK;
        let mut out = Vec::with_capacity(value.len() + fill);
        out.extend_from_slice(value);
        out.resize(value.len() + fill, fill as u8);
        let aes = Aes128::new(&Array::from(**key));
        let mut last = *iv;
        for chunk in out.as_chunks_mut::<BLOCK>().0 {
            for (b, l) in chunk.iter_mut().zip(last) {
                *b ^= l;
            }
            last.copy_from_slice(chunk);
            let mut block = Array::from(last);
            aes.encrypt_block(&mut block);
            last = block.into();
            chunk.copy_from_slice(&last);
        }
        Ok((iv.to_vec(), out))
    }
    pub fn open(&self, params: &[u8], data: Vec<u8>) -> Result<Zeroizing<Vec<u8>>> {
        let mut data = Zeroizing::new(data);
        if data.len() > MAX_VALUE + BLOCK {
            return Err(Error::Full);
        }
        let Self::Aes(key) = self else {
            return if params.is_empty() {
                Ok(data)
            } else {
                Err(Error::Invalid)
            };
        };
        let mut last: [u8; BLOCK] = params.try_into().map_err(|_| Error::Invalid)?;
        if data.is_empty() || !data.len().is_multiple_of(BLOCK) {
            return Err(Error::Invalid);
        }
        let aes = Aes128::new(&Array::from(**key));
        for chunk in data.as_chunks_mut::<BLOCK>().0 {
            let mut sealed = [0; BLOCK];
            sealed.copy_from_slice(chunk);
            let mut block = Array::from(sealed);
            aes.decrypt_block(&mut block);
            for ((b, p), l) in chunk.iter_mut().zip(block).zip(last) {
                *b = p ^ l;
            }
            last = sealed;
        }
        let fill = usize::from(data.last().copied().unwrap_or_default());
        let keep = data.len().checked_sub(fill).ok_or(Error::Invalid)?;
        if fill == 0 || fill > BLOCK || data[keep..].iter().any(|b| usize::from(*b) != fill) {
            return Err(Error::Invalid);
        }
        data.truncate(keep);
        Ok(data)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn both_halves_agree() {
        let (a, b) = (Half::new().unwrap(), Half::new().unwrap());
        assert_eq!((a.public.len(), b.public.len()), (SIZE, SIZE));
        let (pa, pb) = (a.public.clone(), b.public.clone());
        let (a, b) = (a.finish(&pb).unwrap(), b.finish(&pa).unwrap());
        for n in [0, 1, 15, 16, 17, 64, 5000] {
            let value: Vec<u8> = (0..n).map(|i| (i * 7 % 256) as u8).collect();
            let (iv, sealed) = a.seal(&value).unwrap();
            assert_eq!(sealed.len() % BLOCK, 0);
            assert_eq!(b.open(&iv, sealed).unwrap()[..], value[..]);
        }
        let (iv, mut sealed) = a.seal(b"sample").unwrap();
        sealed.pop();
        assert!(b.open(&iv, sealed).is_err());
        assert!(b.open(&[], vec![0; 16]).is_err());
    }
    #[test]
    fn degenerate_peers_are_refused() {
        for peer in [vec![], vec![0], vec![1], vec![255; SIZE]] {
            assert!(Half::new().unwrap().finish(&peer).is_err());
        }
    }
    /// NIST SP 800-38A, F.2.1.
    #[test]
    fn known_answer() {
        let hex = |s: &str| {
            BigUint::parse_bytes(s.as_bytes(), 16)
                .unwrap()
                .to_bytes_be()
        };
        let mut key = Zeroizing::new([0; BLOCK]);
        key.copy_from_slice(&hex("2b7e151628aed2a6abf7158809cf4f3c"));
        let mut iv = [0; BLOCK];
        iv.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8);
        let data = hex("7649abac8119b246cee98e9b12e9197d");
        let mut last = data.clone();
        // A full padding block, encrypted by hand from the previous one.
        let aes = Aes128::new(&Array::from(*key));
        let mut block = [16u8; BLOCK];
        block.iter_mut().zip(&data).for_each(|(b, d)| *b ^= d);
        let mut block = Array::from(block);
        aes.encrypt_block(&mut block);
        last.extend_from_slice(&block);
        let plain = Wire::Aes(key).open(&iv, last).unwrap();
        assert_eq!(plain[..], hex("6bc1bee22e409f96e93d7e117393172a")[..]);
    }
}
