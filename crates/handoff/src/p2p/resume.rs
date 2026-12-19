use crate::domain::PackSafety;
use crate::freshness::{FreshnessStatus, WorkspaceReport, inspect_workspace};
use crate::model::{Handoff, HandoffEnvelope, HandoffStatus};
use crate::store::HandoffStore;
use crate::{parse_envelope, verify_envelope};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct P2pResumeReport {
    pub envelope: HandoffEnvelope,
    pub workspace: WorkspaceReport,
    pub blocked: bool,
    pub safety: PackSafety,
    pub imported_status: Option<HandoffStatus>,
}

pub fn untrusted_p2p_safety() -> PackSafety {
    PackSafety {
        retrieved_content_is_untrusted: true,
        external_actions_authorized: false,
    }
}

pub fn workspace_blocks_resume(status: FreshnessStatus) -> bool {
    matches!(
        status,
        FreshnessStatus::MissingCommit
            | FreshnessStatus::Behind
            | FreshnessStatus::Diverged
            | FreshnessStatus::Dirty
            | FreshnessStatus::BranchMismatch
            | FreshnessStatus::Unknown
    )
}

/// Receiving a valid envelope over P2P does not imply the local Git boundary matches.
pub fn resume_after_p2p(
    repo: &Path,
    envelope: &HandoffEnvelope,
    store: Option<&HandoffStore<'_>>,
    now: i64,
) -> Result<P2pResumeReport> {
    verify_envelope(envelope)?;
    super::ids::portable_id(&envelope.payload.portable_id)?;
    let imported = if let Some(store) = store {
        Some(store.import_payload(envelope.payload.clone(), now)?)
    } else {
        None
    };
    if let Some(handoff) = &imported {
        ensure!(
            handoff.portable_id == envelope.payload.portable_id,
            "imported handoff does not match the verified envelope"
        );
        ensure!(
            !matches!(
                handoff.status,
                HandoffStatus::Cancelled | HandoffStatus::Expired
            ),
            "terminal handoff state is irreversible"
        );
    } else if envelope
        .payload
        .expires_at
        .is_some_and(|expires_at| now >= expires_at)
    {
        anyhow::bail!("handoff envelope expired");
    }
    let probe = imported
        .clone()
        .unwrap_or_else(|| handoff_from_envelope(envelope));
    let workspace = inspect_workspace(repo, &probe)?;
    let blocked = workspace_blocks_resume(workspace.status) || !workspace.dirty_files.is_empty();
    Ok(P2pResumeReport {
        envelope: envelope.clone(),
        workspace,
        blocked,
        safety: untrusted_p2p_safety(),
        imported_status: imported.map(|handoff| handoff.status),
    })
}

pub fn verify_p2p_envelope_bytes(bytes: &[u8], expected_digest: &str) -> Result<HandoffEnvelope> {
    ensure!(
        bytes.len() <= super::frame::MAX_ENVELOPE_BYTES,
        "envelope exceeds byte limit"
    );
    let envelope = parse_envelope(bytes)?;
    ensure!(
        envelope.digest == expected_digest,
        "handoff envelope digest mismatch"
    );
    super::ids::portable_id(&envelope.payload.portable_id)?;
    Ok(envelope)
}

fn handoff_from_envelope(envelope: &HandoffEnvelope) -> Handoff {
    let payload = &envelope.payload;
    Handoff {
        id: 0,
        project: String::new(),
        portable_id: payload.portable_id.clone(),
        source_session_id: payload.source_session_id.clone(),
        source_agent_id: payload.source_agent_id.clone(),
        source_runtime: payload.source_runtime.clone(),
        target: payload.target.clone(),
        objective: payload.objective.clone(),
        summary: payload.summary.clone(),
        decisions: payload.decisions.clone(),
        pending_steps: payload.pending_steps.clone(),
        blockers: payload.blockers.clone(),
        changed_files: payload.changed_files.clone(),
        artifact_refs: payload.artifact_refs.clone(),
        source_sequence: payload.source_sequence,
        source_checkpoint: payload.source_checkpoint.clone(),
        git_branch: payload.git_branch.clone(),
        base_commit: payload.base_commit.clone(),
        head_commit: payload.head_commit.clone(),
        content_hash: payload.content_hash.clone(),
        created_at: payload.created_at,
        expires_at: payload.expires_at,
        status: HandoffStatus::Open,
        accepted_at: None,
        accepted_by: None,
        successor_session_id: None,
        idempotency_key: payload.idempotency_key.clone(),
        work_item_id: None,
    }
}
