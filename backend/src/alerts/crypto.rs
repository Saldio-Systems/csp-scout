//! Integration secrets at rest: AES-256-GCM under `SECRETS_KEY` (ADR 0010).
//! Layout: version byte || 12-byte nonce || ciphertext with tag.

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, Key, KeyInit, Nonce};

const VERSION: u8 = 1;
const NONCE: usize = 12;

pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key));
    let mut nonce = [0u8; NONCE];
    getrandom::fill(&mut nonce).expect("OS random number generator");
    let ct = cipher
        .encrypt(&Nonce::<Aes256Gcm>::from(nonce), plain)
        .expect("AES-GCM encryption of a small buffer");
    let mut out = Vec::with_capacity(1 + NONCE + ct.len());
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// None for a wrong key, a tampered blob or an unknown version.
pub fn open(key: &[u8; 32], blob: &[u8]) -> Option<Vec<u8>> {
    let (&version, rest) = blob.split_first()?;
    if version != VERSION || rest.len() < NONCE {
        return None;
    }
    let (nonce, ct) = rest.split_at(NONCE);
    let nonce: [u8; NONCE] = nonce.try_into().ok()?;
    Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key))
        .decrypt(&Nonce::<Aes256Gcm>::from(nonce), ct)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper() {
        let key = [7u8; 32];
        let blob = seal(&key, b"tk_secret");
        assert_eq!(open(&key, &blob).as_deref(), Some(&b"tk_secret"[..]));
        // Fresh nonce every time.
        assert_ne!(seal(&key, b"tk_secret"), blob);
        assert!(open(&[8u8; 32], &blob).is_none(), "wrong key");
        let mut bad = blob.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open(&key, &bad).is_none(), "tampered");
        let mut v2 = blob.clone();
        v2[0] = 2;
        assert!(open(&key, &v2).is_none(), "unknown version");
        assert!(open(&key, &[]).is_none());
        assert!(open(&key, &[1, 2, 3]).is_none());
    }
}
