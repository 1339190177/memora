use crate::model::{ENVELOPE_SCHEMA, Handoff, HandoffEnvelope, envelope_digest};
use anyhow::{Context as _, Result, ensure};
use std::fs;
use std::path::Path;

pub fn export_envelope(handoff: &Handoff) -> Result<HandoffEnvelope> {
    let payload = handoff.payload();
    payload.validate()?;
    Ok(HandoffEnvelope {
        schema_version: ENVELOPE_SCHEMA.into(),
        digest: envelope_digest(&payload)?,
        payload,
    })
}

pub fn parse_envelope(bytes: &[u8]) -> Result<HandoffEnvelope> {
    ensure!(!bytes.contains(&0), "handoff envelope contains NUL");
    let envelope: HandoffEnvelope =
        serde_json::from_slice(bytes).context("handoff envelope is not valid JSON")?;
    verify_envelope(&envelope)?;
    Ok(envelope)
}

pub fn verify_envelope(envelope: &HandoffEnvelope) -> Result<()> {
    ensure!(
        envelope.schema_version == ENVELOPE_SCHEMA,
        "unsupported handoff envelope schema"
    );
    envelope.payload.validate()?;
    let expected = envelope_digest(&envelope.payload)?;
    ensure!(
        envelope.digest == expected,
        "handoff envelope digest mismatch"
    );
    Ok(())
}

pub fn write_envelope_file(path: &Path, envelope: &HandoffEnvelope) -> Result<()> {
    verify_envelope(envelope)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_vec_pretty(envelope)?)?;
    Ok(())
}

pub fn read_envelope_file(path: &Path) -> Result<HandoffEnvelope> {
    parse_envelope(&fs::read(path)?)
}
