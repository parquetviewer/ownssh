//! Pairing code: how the root key reaches the second device.
//!
//! The transfer channel is the user — clipboard, AirDrop, a photo of the screen.
//! That is deliberate: both machines belong to one person, and moving 60 bytes by
//! hand is more trustworthy than any protocol we could run over a network we do
//! not control. The flip side is that the code IS the key: anyone who reads it
//! owns every credential in the vault, which the UI has to say out loud.
//!
//! Format: ownssh-pair-v1:<base64url(json)>:<first 8 hex of sha256(json)>
//! The checksum is not security — it turns a truncated paste into a clear error
//! instead of an adopted garbage key.

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PAIRING_PREFIX: &str = "ownssh-pair-v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PairingPayload {
    pub v: u32,
    /// Root key, 32 bytes, base64.
    pub srk: String,
    pub device_name: String,
    pub created_at: i64,
}

fn checksum(json: &str) -> String {
    hex::encode(Sha256::digest(json.as_bytes()))[..8].to_string()
}

pub fn encode_pairing(payload: &PairingPayload) -> String {
    let json = serde_json::to_string(payload).expect("payload serialises");
    let body = URL_SAFE_NO_PAD.encode(json.as_bytes());
    format!("{PAIRING_PREFIX}:{body}:{}", checksum(&json))
}

pub fn decode_pairing(code: &str) -> Result<PairingPayload> {
    let parts: Vec<&str> = code.trim().split(':').collect();
    if parts.len() != 3 || parts[0] != PAIRING_PREFIX {
        bail!("This is not an OwnSSH pairing code");
    }

    let json_bytes = URL_SAFE_NO_PAD
        .decode(parts[1].trim_end_matches('='))
        .map_err(|_| anyhow!("Pairing code is damaged"))?;
    let json = String::from_utf8(json_bytes).map_err(|_| anyhow!("Pairing code is damaged"))?;

    if checksum(&json) != parts[2] {
        bail!("Pairing code is incomplete or was altered — copy the whole line");
    }

    let payload: PairingPayload = serde_json::from_str(&json).map_err(|_| anyhow!("Pairing code is damaged"))?;
    if payload.v != 1 {
        bail!("Unsupported pairing code version {}", payload.v);
    }
    match STANDARD.decode(&payload.srk) {
        Ok(key) if key.len() == 32 => {}
        _ => bail!("Pairing code carries a malformed key"),
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> PairingPayload {
        PairingPayload {
            v: 1,
            srk: STANDARD.encode([9u8; 32]),
            device_name: "laptop".into(),
            created_at: 1_700_000_000_000,
        }
    }

    #[test]
    fn round_trip() {
        let code = encode_pairing(&payload());
        assert!(code.starts_with("ownssh-pair-v1:"));
        assert_eq!(decode_pairing(&code).unwrap(), payload());
        assert_eq!(decode_pairing(&format!("  {code}\n")).unwrap(), payload());
    }

    #[test]
    fn truncated_or_foreign_codes_are_refused() {
        let code = encode_pairing(&payload());
        assert!(decode_pairing(&code[..code.len() - 3]).is_err());
        assert!(decode_pairing("hello").is_err());
        let mut altered = code.clone().into_bytes();
        altered[20] ^= 1;
        assert!(decode_pairing(&String::from_utf8_lossy(&altered)).is_err());
    }

    /// Code produced by the Electron build's pairing.ts for the same payload.
    #[test]
    fn decodes_a_node_code() {
        // node: encodePairing({v:1, srk:Buffer.alloc(32,9).toString('base64'), deviceName:'laptop', createdAt:1700000000000})
        let node = "ownssh-pair-v1:eyJ2IjoxLCJzcmsiOiJDUWtKQ1FrSkNRa0pDUWtKQ1FrSkNRa0pDUWtKQ1FrSkNRa0pDUWtKQ1FrPSIsImRldmljZU5hbWUiOiJsYXB0b3AiLCJjcmVhdGVkQXQiOjE3MDAwMDAwMDAwMDB9:c2333b1c";
        assert_eq!(decode_pairing(node).unwrap(), payload());
        // ...and ours must be byte-identical, so the Electron build can read it too
        assert_eq!(encode_pairing(&payload()), node);
    }
}
