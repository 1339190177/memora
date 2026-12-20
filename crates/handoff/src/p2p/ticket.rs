use super::ids::{self, ct_secret_eq};
use anyhow::{Context as _, Result, ensure};
use base64::Engine as _;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

pub const TICKET_PREFIX: &str = "memoraft1";
pub const SESSION_TICKET_PREFIX: &str = "memorasess1";

#[derive(Clone, Serialize, Deserialize)]
pub struct MemoraHandoffTicket {
    pub endpoint_addr: EndpointAddr,
    pub portable_id: String,
    pub envelope_digest: String,
    pub one_time_secret: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for MemoraHandoffTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoraHandoffTicket")
            .field("endpoint_addr", &self.endpoint_addr)
            .field("portable_id", &self.portable_id)
            .field("envelope_digest", &self.envelope_digest)
            .field("one_time_secret", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl MemoraHandoffTicket {
    pub fn validate_shape(&self) -> Result<()> {
        ids::portable_id(&self.portable_id)?;
        ensure!(
            self.envelope_digest.starts_with("blake3:") && self.envelope_digest.len() <= 80,
            "envelope digest is invalid"
        );
        ensure!(
            self.one_time_secret.len() == 64
                && self.one_time_secret.bytes().all(|b| b.is_ascii_hexdigit()),
            "one-time secret is invalid"
        );
        ensure!(self.expires_at > 0, "expires_at must be positive");
        Ok(())
    }

    pub fn encode(&self) -> Result<String> {
        self.validate_shape()?;
        let json = serde_json::to_vec(self)?;
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        Ok(format!("{TICKET_PREFIX}{encoded}"))
    }

    pub fn decode(value: &str) -> Result<Self> {
        let trimmed = value.trim();
        let payload = trimmed
            .strip_prefix(TICKET_PREFIX)
            .context("ticket prefix mismatch")?;
        ensure!(payload.len() <= 8_192, "ticket is too large");
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .context("ticket is not valid base64url")?;
        ensure!(json.len() <= 6_144, "ticket payload is too large");
        let ticket: Self = serde_json::from_slice(&json).context("ticket JSON is invalid")?;
        ticket.validate_shape()?;
        Ok(ticket)
    }

    pub fn secret_matches(&self, presented: &str) -> bool {
        ct_secret_eq(&self.one_time_secret, presented)
    }

    /// Ticket expiry is judged by the serving/issuing side clock.
    pub fn is_expired_at(&self, issuer_now: i64) -> bool {
        issuer_now >= self.expires_at
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct MemoraSessionTicket {
    pub endpoint_addr: EndpointAddr,
    pub coordinator_id: String,
}

impl std::fmt::Debug for MemoraSessionTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoraSessionTicket")
            .field("endpoint_addr", &self.endpoint_addr)
            .field("coordinator_id", &self.coordinator_id)
            .finish()
    }
}

impl MemoraSessionTicket {
    pub fn validate_shape(&self) -> Result<()> {
        ids::endpoint_id_from_hex(&self.coordinator_id)?;
        ensure!(
            self.endpoint_addr.ip_addrs().next().is_some()
                || self.endpoint_addr.relay_urls().next().is_some(),
            "session ticket has no dialable path"
        );
        ensure!(
            ids::endpoint_id_hex(self.endpoint_addr.id) == self.coordinator_id,
            "session ticket coordinator_id does not match endpoint address"
        );
        Ok(())
    }

    pub fn encode(&self) -> Result<String> {
        self.validate_shape()?;
        let json = serde_json::to_vec(self)?;
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json);
        Ok(format!("{SESSION_TICKET_PREFIX}{encoded}"))
    }

    pub fn decode(value: &str) -> Result<Self> {
        let trimmed = value.trim();
        let payload = trimmed
            .strip_prefix(SESSION_TICKET_PREFIX)
            .context("session ticket prefix mismatch")?;
        ensure!(payload.len() <= 8_192, "session ticket is too large");
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .context("session ticket is not valid base64url")?;
        ensure!(json.len() <= 6_144, "session ticket payload is too large");
        let ticket: Self =
            serde_json::from_slice(&json).context("session ticket JSON is invalid")?;
        ticket.validate_shape()?;
        Ok(ticket)
    }

    pub fn coordinator_key(&self) -> Result<iroh::PublicKey> {
        ids::endpoint_id_from_hex(&self.coordinator_id)
    }
}
