//! Encrypted container used both for the local vault and for the files
//! exchanged between devices. Byte-compatible with the Electron build.
//!
//! Layout:
//!   magic      8   "OWNSSH1\0"
//!   version    1
//!   alg        1   1 = AES-256-GCM
//!   deviceId  16   raw bytes of the writing device's id
//!   seq        8   u64 LE, monotonic per device — replay protection
//!   writtenAt  8   u64 LE, epoch ms
//!   nonce     12
//!   body           ciphertext || tag(16), AAD = the 54 byte header
//!
//! deviceId and seq stay in the clear so a peer can reject a rolled-back file
//! without holding the key; binding them through the AAD keeps them honest.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Result, anyhow, bail};
use hkdf::Hkdf;
use sha2::Sha256;

pub const MAGIC: &[u8; 8] = b"OWNSSH1\0";
pub const VERSION: u8 = 1;
pub const ALG_AES_256_GCM: u8 = 1;

const HEADER_SIZE: usize = 54;
const TAG_SIZE: usize = 16;
const NONCE_SIZE: usize = 12;
pub const KEY_SIZE: usize = 32;
const DEVICE_ID_SIZE: usize = 16;
const HKDF_SALT: &[u8] = b"ownssh/v1";

pub type Key = [u8; KEY_SIZE];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerMeta {
    /// 32 hex characters — 16 raw bytes.
    pub device_id: String,
    pub seq: u64,
    pub written_at: u64,
}

pub fn generate_root_key() -> Key {
    let mut key = [0u8; KEY_SIZE];
    rand::fill(&mut key[..]);
    key
}

pub fn generate_device_id() -> String {
    let mut id = [0u8; DEVICE_ID_SIZE];
    rand::fill(&mut id[..]);
    hex::encode(id)
}

/// Subkeys never leave this module's contract: one purpose, one key.
pub fn derive_key(root_key: &Key, info: &str) -> Key {
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), root_key);
    let mut okm = [0u8; KEY_SIZE];
    hk.expand(info.as_bytes(), &mut okm)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    okm
}

fn encode_header(meta: &ContainerMeta, nonce: &[u8; NONCE_SIZE]) -> Result<[u8; HEADER_SIZE]> {
    let device_id = hex::decode(&meta.device_id).map_err(|_| anyhow!("deviceId must be 16 bytes in hex"))?;
    if device_id.len() != DEVICE_ID_SIZE {
        bail!("deviceId must be 16 bytes in hex");
    }

    let mut header = [0u8; HEADER_SIZE];
    header[..8].copy_from_slice(MAGIC);
    header[8] = VERSION;
    header[9] = ALG_AES_256_GCM;
    header[10..26].copy_from_slice(&device_id);
    header[26..34].copy_from_slice(&meta.seq.to_le_bytes());
    header[34..42].copy_from_slice(&meta.written_at.to_le_bytes());
    header[42..54].copy_from_slice(nonce);
    Ok(header)
}

pub fn seal(key: &Key, plaintext: &[u8], meta: &ContainerMeta) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE_SIZE];
    rand::fill(&mut nonce[..]);
    let header = encode_header(meta, &nonce)?;

    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("Key must be 32 bytes"))?;
    let body = cipher
        .encrypt(&Nonce::try_from(&nonce[..]).expect("12-byte nonce"), Payload { msg: plaintext, aad: &header })
        .map_err(|_| anyhow!("Encryption failed"))?;

    let mut out = Vec::with_capacity(HEADER_SIZE + body.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&body);
    Ok(out)
}

pub fn read_meta(container: &[u8]) -> Result<ContainerMeta> {
    if container.len() < HEADER_SIZE + TAG_SIZE {
        bail!("Container is truncated");
    }
    if &container[..8] != MAGIC {
        bail!("Not an OwnSSH container");
    }
    if container[8] != VERSION {
        bail!("Unsupported container version {}", container[8]);
    }
    if container[9] != ALG_AES_256_GCM {
        bail!("Unsupported container algorithm {}", container[9]);
    }

    Ok(ContainerMeta {
        device_id: hex::encode(&container[10..26]),
        seq: u64::from_le_bytes(container[26..34].try_into().unwrap()),
        written_at: u64::from_le_bytes(container[34..42].try_into().unwrap()),
    })
}

/// Fails if the container was tampered with, truncated or sealed with another key.
pub fn open(key: &Key, container: &[u8]) -> Result<(ContainerMeta, Vec<u8>)> {
    let meta = read_meta(container)?;
    let header = &container[..HEADER_SIZE];
    let nonce = &container[42..HEADER_SIZE];
    let body = &container[HEADER_SIZE..];

    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("Key must be 32 bytes"))?;
    let plaintext = cipher
        .decrypt(&Nonce::try_from(nonce).map_err(|_| anyhow!("Container nonce is malformed"))?, Payload { msg: body, aad: header })
        .map_err(|_| anyhow!("Container could not be decrypted — wrong key, or it was altered"))?;
    Ok((meta, plaintext))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> ContainerMeta {
        ContainerMeta { device_id: "00112233445566778899aabbccddeeff".into(), seq: 7, written_at: 1_700_000_000_000 }
    }

    #[test]
    fn round_trip() {
        let key = derive_key(&generate_root_key(), "local-vault");
        let sealed = seal(&key, b"secret payload", &meta()).unwrap();
        let (m, plain) = open(&key, &sealed).unwrap();
        assert_eq!(plain, b"secret payload");
        assert_eq!(m, meta());
        assert_eq!(read_meta(&sealed).unwrap(), meta());
    }

    #[test]
    fn tampered_header_is_rejected() {
        let key = derive_key(&generate_root_key(), "local-vault");
        let mut sealed = seal(&key, b"x", &meta()).unwrap();
        // Roll the sequence number back: the AAD binding must catch it
        sealed[26] = 0;
        assert!(open(&key, &sealed).is_err());
    }

    #[test]
    fn wrong_key_and_purpose_are_rejected() {
        let root = generate_root_key();
        let sealed = seal(&derive_key(&root, "local-vault"), b"x", &meta()).unwrap();
        assert!(open(&derive_key(&root, "sync-file"), &sealed).is_err());
        assert!(open(&derive_key(&generate_root_key(), "local-vault"), &sealed).is_err());
    }

    #[test]
    fn truncated_and_foreign_files_are_rejected() {
        assert!(read_meta(&[0u8; 10]).is_err());
        assert!(read_meta(&[0u8; 100]).is_err());
    }

    /// Vectors produced by the Electron build's own vault-crypto.ts (Node
    /// crypto), to keep the two implementations byte-compatible: a vault or a
    /// sync file written by either must open in the other.
    #[test]
    fn hkdf_matches_node() {
        let key = derive_key(&[1u8; 32], "local-vault");
        assert_eq!(
            hex::encode(key),
            "3f4a017fd49700d591ed1de4f011d67896a499ad5d760db341307e4dc03b5bcf"
        );
    }

    #[test]
    fn opens_a_container_sealed_by_node() {
        let key = derive_key(&[1u8; 32], "local-vault");
        let container = hex::decode(
            "4f574e5353483100010100112233445566778899aabbccddeeff07000000000000000068e5cf8b0100000102030405060708090a0b0c5d40013cb5f72e657b7b025e4ad229a1424ce397dde17288211d81d4e1ba26",
        )
        .unwrap();
        let (m, plain) = open(&key, &container).unwrap();
        assert_eq!(plain, b"hello from node");
        assert_eq!(m, meta());
    }
}
