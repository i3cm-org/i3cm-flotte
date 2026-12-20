// SPDX-License-Identifier: Apache-2.0
//! The drone's sealing key: codes for its agents arrive sealed to it.
//!
//! A fresh P-256 key pair is made at each start; the private key lives only in memory, so a code
//! sealed before a restart can no longer be opened. The format of a sealed code (Base64,
//! standard alphabet, padded):
//!
//! `ephemeral public key (65 bytes, uncompressed point) || nonce (12 bytes) || ciphertext and tag`
//!
//! The key of AES-256-GCM is HKDF-SHA-256 (empty salt, info [`INFO`]) of the ECDH shared secret
//! (its x coordinate); the additional data is the id of the agent the code belongs to.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rand_core::OsRng;
use sha2::Sha256;
use zeroize::Zeroizing;

/// The HKDF info of this format.
pub const INFO: &[u8] = b"i3cm-flotte seal v1";
/// Most characters of a sealed code.
pub const MAX_SEALED: usize = 512;
const POINT: usize = 65;
const NONCE: usize = 12;
const TAG: usize = 16;

/// Why a sealed code could not be opened (all of them are reported as a stale key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    Base64,
    Length,
    Point,
    Tag,
    Text,
}

pub struct SealKey {
    secret: SecretKey,
    public: String,
}

fn aead_key(secret: &SecretKey, public: &PublicKey) -> Zeroizing<[u8; 32]> {
    let shared = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), public.as_affine());
    let hk = Hkdf::<Sha256>::new(None, shared.raw_secret_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    // 32 bytes are always within HKDF-SHA-256's limit
    hk.expand(INFO, key.as_mut())
        .expect("32 bytes of HKDF-SHA-256");
    key
}

fn point_bytes(public: &PublicKey) -> Vec<u8> {
    public.to_encoded_point(false).as_bytes().to_vec()
}

impl SealKey {
    /// A fresh key pair from the system's random source.
    pub fn generate() -> SealKey {
        Self::from_secret(SecretKey::random(&mut OsRng))
    }

    fn from_secret(secret: SecretKey) -> SealKey {
        let public = STANDARD.encode(point_bytes(&secret.public_key()));
        SealKey { secret, public }
    }

    /// The public key as the module keeps it: Base64 of the uncompressed point.
    pub fn public_b64(&self) -> &str {
        &self.public
    }

    /// Opens a sealed code for the agent `agent_id`. The plaintext is wiped when dropped.
    pub fn open(&self, sealed: &str, agent_id: &str) -> Result<Zeroizing<String>, OpenError> {
        if sealed.is_empty() || sealed.len() > MAX_SEALED {
            return Err(OpenError::Length);
        }
        let raw = STANDARD.decode(sealed).map_err(|_| OpenError::Base64)?;
        if raw.len() <= POINT + NONCE + TAG {
            return Err(OpenError::Length);
        }
        let (point, rest) = raw.split_at(POINT);
        let (nonce, ciphertext) = rest.split_at(NONCE);
        if point[0] != 0x04 {
            return Err(OpenError::Point);
        }
        let ephemeral = PublicKey::from_sec1_bytes(point).map_err(|_| OpenError::Point)?;
        let key = aead_key(&self.secret, &ephemeral);
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| OpenError::Tag)?;
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: ciphertext,
                        aad: agent_id.as_bytes(),
                    },
                )
                .map_err(|_| OpenError::Tag)?,
        );
        let text = std::str::from_utf8(&plain).map_err(|_| OpenError::Text)?;
        Ok(Zeroizing::new(text.to_string()))
    }
}

/// Seals `code` for the public key `public_b64` (Base64 of the uncompressed point), as the page
/// does, with a fresh ephemeral key and nonce; for tests.
#[cfg(test)]
pub fn seal(public_b64: &str, agent_id: &str, code: &str) -> String {
    use rand_core::RngCore;
    let mut nonce = [0u8; NONCE];
    OsRng.fill_bytes(&mut nonce);
    seal_with(
        public_b64,
        agent_id,
        code,
        &SecretKey::random(&mut OsRng),
        &nonce,
    )
}

/// As [`seal`], with a given ephemeral key and nonce (for the shared test vector).
#[cfg(test)]
pub fn seal_with(
    public_b64: &str,
    agent_id: &str,
    code: &str,
    ephemeral: &SecretKey,
    nonce: &[u8; NONCE],
) -> String {
    let public = PublicKey::from_sec1_bytes(&STANDARD.decode(public_b64).unwrap()).unwrap();
    let key = aead_key(ephemeral, &public);
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).unwrap();
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: code.as_bytes(),
                aad: agent_id.as_bytes(),
            },
        )
        .unwrap();
    let mut out = point_bytes(&ephemeral.public_key());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ciphertext);
    STANDARD.encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = "0190a0b0-0000-7000-8000-00000000000a";

    /// The shared vector (`tests/vectors/seal.json`), as the page and the test helper use it.
    fn vector() -> serde_json::Value {
        serde_json::from_str(include_str!("../../tests/vectors/seal.json")).unwrap()
    }

    fn scalar(hex: &str) -> SecretKey {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        SecretKey::from_slice(&bytes).unwrap()
    }

    #[test]
    fn the_shared_vector_opens_and_is_reproduced() {
        let v = vector();
        let s = |k: &str| v[k].as_str().unwrap();
        let k = SealKey::from_secret(scalar(s("recipientPrivateKey")));
        assert_eq!(k.public_b64(), s("sealKey"));
        assert_eq!(k.open(s("sealed"), s("agent")).unwrap().as_str(), s("code"));
        let nonce: [u8; NONCE] = STANDARD.decode(s("nonce")).unwrap().try_into().unwrap();
        let sealed = seal_with(
            s("sealKey"),
            s("agent"),
            s("code"),
            &scalar(s("ephemeralPrivateKey")),
            &nonce,
        );
        assert_eq!(sealed, s("sealed"));
    }

    #[test]
    fn public_key_is_an_uncompressed_point() {
        let k = SealKey::generate();
        let raw = STANDARD.decode(k.public_b64()).unwrap();
        assert_eq!(raw.len(), 65);
        assert_eq!(raw[0], 4);
        assert!(k.public_b64().len() <= 200);
        assert_ne!(k.public_b64(), SealKey::generate().public_b64());
    }

    #[test]
    fn a_sealed_code_opens() {
        let k = SealKey::generate();
        let sealed = seal(k.public_b64(), AGENT, "inv_code-1");
        assert!(sealed.len() <= MAX_SEALED);
        assert_eq!(k.open(&sealed, AGENT).unwrap().as_str(), "inv_code-1");
    }

    #[test]
    fn a_tampered_byte_is_refused() {
        let k = SealKey::generate();
        let raw = STANDARD
            .decode(seal(k.public_b64(), AGENT, "inv_code-1"))
            .unwrap();
        for at in [POINT + 1, POINT + NONCE, raw.len() - 1] {
            let mut bad = raw.clone();
            bad[at] ^= 0x01;
            assert_eq!(
                k.open(&STANDARD.encode(&bad), AGENT),
                Err(OpenError::Tag),
                "{at}"
            );
        }
        let mut bad = raw.clone();
        bad[10] ^= 0x01;
        assert!(k.open(&STANDARD.encode(&bad), AGENT).is_err());
    }

    #[test]
    fn another_agent_or_key_cannot_open_it() {
        let k = SealKey::generate();
        let sealed = seal(k.public_b64(), AGENT, "inv_code-1");
        assert_eq!(
            k.open(&sealed, "0190a0b0-0000-7000-8000-00000000000b"),
            Err(OpenError::Tag)
        );
        // after a restart the drone has a new key
        assert_eq!(
            SealKey::generate().open(&sealed, AGENT),
            Err(OpenError::Tag)
        );
    }

    #[test]
    fn malformed_input_is_refused() {
        let k = SealKey::generate();
        assert_eq!(k.open("", AGENT), Err(OpenError::Length));
        assert_eq!(k.open("not base64!", AGENT), Err(OpenError::Base64));
        assert_eq!(k.open(&"A".repeat(600), AGENT), Err(OpenError::Length));
        assert_eq!(
            k.open(&STANDARD.encode([4u8; 90]), AGENT),
            Err(OpenError::Length)
        );
        // a point that is not on the curve, and a compressed prefix
        let mut raw = STANDARD
            .decode(seal(k.public_b64(), AGENT, "inv_code-1"))
            .unwrap();
        raw[1..65].fill(0xff);
        assert_eq!(k.open(&STANDARD.encode(&raw), AGENT), Err(OpenError::Point));
        raw[0] = 2;
        assert_eq!(k.open(&STANDARD.encode(&raw), AGENT), Err(OpenError::Point));
    }
}
