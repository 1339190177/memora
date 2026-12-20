use crate::validate;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};

pub const MAX_SESSION_ID_LEN: usize = 80;
pub const MAX_AGENT_LABEL_LEN: usize = 64;
pub const MAX_SESSION_REF_LEN: usize = 256;

pub fn portable_id(value: &str) -> Result<()> {
    validate::portable_id(value)?;
    reject_path_token(value, "portable id")
}

pub fn session_id(value: &str) -> Result<()> {
    validate::text(value, "session id", MAX_SESSION_ID_LEN, true)?;
    ensure!(
        value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
        "session id contains invalid characters"
    );
    reject_path_token(value, "session id")
}

pub fn agent_label(value: &str) -> Result<()> {
    validate::text(value, "agent label", MAX_AGENT_LABEL_LEN, true)?;
    reject_path_token(value, "agent label")
}

pub fn session_ref_id(value: &str) -> Result<()> {
    validate::text(value, "session ref", MAX_SESSION_REF_LEN, true)?;
    reject_path_token(value, "session ref")
}

pub fn reject_path_token(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.contains('/')
            && !value.contains('\\')
            && !value.contains("..")
            && !value.contains('\0')
            && !value.starts_with('.')
            && !value.starts_with("file:"),
        "{label} must be an opaque identifier"
    );
    Ok(())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(value: &str) -> Result<Vec<u8>> {
    ensure!(value.len().is_multiple_of(2), "hex value has odd length");
    let mut out = Vec::with_capacity(value.len() / 2);
    let bytes = value.as_bytes();
    for chunk in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => anyhow::bail!("invalid hex digit"),
    }
}

pub fn endpoint_id_from_hex(value: &str) -> Result<iroh::PublicKey> {
    let bytes = hex_decode(value)?;
    ensure!(bytes.len() == 32, "endpoint id must be 32 bytes");
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    iroh::PublicKey::from_bytes(&key).map_err(|error| anyhow::anyhow!(error))
}

pub fn endpoint_id_hex(id: iroh::EndpointId) -> String {
    hex_encode(id.as_bytes())
}

/// Constant-time equality after hashing, so secret length is not leaked by the compare loop.
pub fn ct_secret_eq(left: &str, right: &str) -> bool {
    let left_hash = blake3::hash(left.as_bytes());
    let right_hash = blake3::hash(right.as_bytes());
    ct_bytes_eq(left_hash.as_bytes(), right_hash.as_bytes()) && left.len() == right.len()
}

pub fn ct_bytes_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

const PASSPHRASE_KDF_CONTEXT: &str = "memora.p2p.session-passphrase.v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PassphraseVerifier {
    pub salt: String,
    pub hash: String,
}

impl PassphraseVerifier {
    pub fn generate(passphrase: &str) -> Result<Self> {
        let mut salt = [0u8; 32];
        getrandom::fill(&mut salt).map_err(|error| anyhow::anyhow!("getrandom failed: {error}"))?;
        Ok(Self {
            salt: hex_encode(&salt),
            hash: hash_passphrase(&salt, passphrase),
        })
    }

    pub fn verify(&self, passphrase: &str) -> bool {
        let Ok(salt) = hex_decode(&self.salt) else {
            return false;
        };
        let Ok(expected) = hex_decode(&self.hash) else {
            return false;
        };
        if salt.len() != 32 || expected.len() != 32 {
            return false;
        }
        let mut salt_bytes = [0u8; 32];
        salt_bytes.copy_from_slice(&salt);
        ct_bytes_eq(
            hash_passphrase_bytes(&salt_bytes, passphrase).as_bytes(),
            &expected,
        )
    }
}

fn hash_passphrase(salt: &[u8; 32], passphrase: &str) -> String {
    hex_encode(hash_passphrase_bytes(salt, passphrase).as_bytes())
}

fn hash_passphrase_bytes(salt: &[u8; 32], passphrase: &str) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new_derive_key(PASSPHRASE_KDF_CONTEXT);
    hasher.update(salt);
    hasher.update(passphrase.as_bytes());
    hasher.finalize()
}

pub fn parse_verifier(value: &PassphraseVerifier) -> Result<()> {
    let salt = hex_decode(&value.salt).context("passphrase salt is invalid")?;
    let hash = hex_decode(&value.hash).context("passphrase hash is invalid")?;
    ensure!(salt.len() == 32, "passphrase salt must be 32 bytes");
    ensure!(hash.len() == 32, "passphrase hash must be 32 bytes");
    Ok(())
}

pub fn random_secret() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("getrandom failed: {error}"))?;
    Ok(hex_encode(&bytes))
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
