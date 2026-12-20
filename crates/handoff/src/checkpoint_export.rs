//! Portable checkpoint evidence packets for sharing outside the local store.
//!
//! Packets never include raw transcripts or local filesystem paths. Rejected
//! checkpoints stay excluded; proposed checkpoints require an explicit opt-in.

use crate::checkpoint::{
    CheckpointAudit, CheckpointChange, CheckpointPr, CheckpointValidation, CheckpointView,
    contains_local_fs_path, redact_mcp,
};
use serde::{Deserialize, Serialize};

pub const PACKET_SCHEMA: &str = "memora.checkpoint.packet.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PacketSession {
    pub session_id: String,
    pub agent: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PacketCommit {
    pub commit_sha: String,
    pub confidence: String,
    pub method: String,
    pub reason: Option<String>,
    pub trailer_key: Option<String>,
    pub review_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PacketAudit {
    pub at: i64,
    pub actor: String,
    pub action: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PacketCheckpoint {
    pub id: String,
    pub intent: String,
    pub review_status: String,
    pub branch: Option<String>,
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub audit: Vec<PacketAudit>,
    pub sessions: Vec<PacketSession>,
    pub changes: Vec<CheckpointChange>,
    pub validations: Vec<CheckpointValidation>,
    pub commits: Vec<PacketCommit>,
    pub pull_requests: Vec<CheckpointPr>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IntentCorrelationPacket {
    pub schema_version: String,
    pub exported_at: i64,
    pub include_proposed: bool,
    pub checkpoints: Vec<PacketCheckpoint>,
}

pub fn packet_from_views(
    views: Vec<CheckpointView>,
    include_proposed: bool,
    exported_at: i64,
) -> IntentCorrelationPacket {
    IntentCorrelationPacket {
        schema_version: PACKET_SCHEMA.to_string(),
        exported_at,
        include_proposed,
        checkpoints: views.into_iter().map(packet_checkpoint).collect(),
    }
}

pub fn render_markdown(packet: &IntentCorrelationPacket) -> String {
    let mut out = String::from("# Memora checkpoint evidence\n\n");
    out.push_str(&format!("Schema: `{}`\n\n", packet.schema_version));
    if packet.checkpoints.is_empty() {
        out.push_str("No matching confirmed checkpoints.\n");
        return out;
    }
    for checkpoint in &packet.checkpoints {
        out.push_str(&format!(
            "## {} — {}\n\n",
            checkpoint.id,
            md_cell(&checkpoint.intent)
        ));
        out.push_str(&format!("- Review: {}\n", checkpoint.review_status));
        if let Some(branch) = &checkpoint.branch {
            out.push_str(&format!("- Branch: {branch}\n"));
        }
        out.push_str(&format!("- Source: {}\n\n", checkpoint.source));
        out.push_str("### Intent\n\n");
        out.push_str(&checkpoint.intent);
        out.push_str("\n\n");
        if !checkpoint.sessions.is_empty() {
            out.push_str("### Sessions\n\n");
            out.push_str("| Session | Agent | Started | Ended |\n| --- | --- | --- | --- |\n");
            for session in &checkpoint.sessions {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    md_cell(&session.session_id),
                    md_cell(session.agent.as_deref().unwrap_or("")),
                    opt_i64(session.started_at),
                    opt_i64(session.ended_at)
                ));
            }
            out.push('\n');
        }
        if !checkpoint.changes.is_empty() {
            out.push_str("### Changes\n\n");
            for change in &checkpoint.changes {
                let symbol = change.symbol_name.as_deref().unwrap_or("");
                let kind = change.change_kind.as_deref().unwrap_or("changed");
                if symbol.is_empty() {
                    out.push_str(&format!("- `{}` ({kind})\n", change.path));
                } else {
                    out.push_str(&format!("- `{}` `{symbol}` ({kind})\n", change.path));
                }
            }
            out.push('\n');
        }
        if !checkpoint.validations.is_empty() {
            out.push_str("### Validations\n\n");
            out.push_str("| Kind | Status | Command |\n| --- | --- | --- |\n");
            for validation in &checkpoint.validations {
                out.push_str(&format!(
                    "| {} | {} | {} |\n",
                    md_cell(&validation.kind),
                    md_cell(&validation.status),
                    md_cell(validation.command.as_deref().unwrap_or(""))
                ));
            }
            out.push('\n');
        }
        if !checkpoint.commits.is_empty() {
            out.push_str("### Commits\n\n");
            out.push_str("| SHA | Confidence | Method | Reason |\n| --- | --- | --- | --- |\n");
            for commit in &checkpoint.commits {
                out.push_str(&format!(
                    "| `{}` | {} | {} | {} |\n",
                    commit.commit_sha,
                    md_cell(&commit.confidence),
                    md_cell(&commit.method),
                    md_cell(commit.reason.as_deref().unwrap_or(""))
                ));
            }
            out.push('\n');
        }
        if !checkpoint.pull_requests.is_empty() {
            out.push_str("### Pull requests\n\n");
            for pr in &checkpoint.pull_requests {
                let title = pr.title.as_deref().unwrap_or("");
                out.push_str(&format!(
                    "- {}#{} {} ({})\n",
                    pr.provider, pr.pr_number, title, pr.review_status
                ));
            }
            out.push('\n');
        }
        if !checkpoint.audit.is_empty() {
            out.push_str("### Review audit\n\n");
            for event in &checkpoint.audit {
                out.push_str(&format!(
                    "- {} {} ({})\n",
                    event.at, event.action, event.actor
                ));
            }
            out.push('\n');
        }
    }
    out
}

fn packet_checkpoint(view: CheckpointView) -> PacketCheckpoint {
    let view = redact_export(view);
    PacketCheckpoint {
        id: view.checkpoint.id,
        intent: redact_text(&view.checkpoint.intent),
        review_status: view.checkpoint.review_status,
        branch: view.checkpoint.branch.map(|branch| redact_text(&branch)),
        source: redact_text(&view.checkpoint.source),
        created_at: view.checkpoint.created_at,
        updated_at: view.checkpoint.updated_at,
        audit: view.audit.into_iter().map(packet_audit).collect(),
        sessions: view
            .slices
            .into_iter()
            .map(|slice| PacketSession {
                session_id: redact_text(&slice.session_id),
                agent: slice.agent.map(|agent| redact_text(&agent)),
                started_at: slice.started_at,
                ended_at: slice.ended_at,
            })
            .collect(),
        changes: view.changes.into_iter().map(redact_change).collect(),
        validations: view
            .validations
            .into_iter()
            .map(redact_validation)
            .collect(),
        commits: view
            .commits
            .into_iter()
            .map(|commit| PacketCommit {
                method: redact_text(commit.trailer_key.as_deref().unwrap_or("heuristic")),
                commit_sha: commit.commit_sha,
                confidence: commit.confidence,
                reason: commit.confidence_reason.map(|reason| redact_text(&reason)),
                trailer_key: commit.trailer_key.map(|key| redact_text(&key)),
                review_status: commit.review_status,
            })
            .collect(),
        pull_requests: view.pull_requests.into_iter().map(redact_pr).collect(),
    }
}

fn packet_audit(event: CheckpointAudit) -> PacketAudit {
    PacketAudit {
        at: event.at,
        actor: redact_text(&event.actor),
        action: redact_text(&event.action),
    }
}

fn redact_change(mut change: CheckpointChange) -> CheckpointChange {
    change.path = redact_text(&change.path);
    change.symbol_name = change.symbol_name.map(|value| redact_text(&value));
    change.stable_id = change.stable_id.map(|value| redact_text(&value));
    change
}

fn redact_validation(mut validation: CheckpointValidation) -> CheckpointValidation {
    validation.kind = redact_text(&validation.kind);
    validation.status = redact_text(&validation.status);
    validation.check_identity = validation.check_identity.map(|value| redact_text(&value));
    validation
}

fn redact_pr(mut pr: CheckpointPr) -> CheckpointPr {
    pr.provider = redact_text(&pr.provider);
    pr.pr_url = pr.pr_url.map(|value| redact_text(&value));
    pr.title = pr.title.map(|value| redact_text(&value));
    pr.state = pr.state.map(|value| redact_text(&value));
    pr.head_branch = pr.head_branch.map(|value| redact_text(&value));
    pr.base_branch = pr.base_branch.map(|value| redact_text(&value));
    pr
}

pub fn redact_export(view: CheckpointView) -> CheckpointView {
    let mut view = redact_mcp(view);
    view.checkpoint.intent = redact_text(&view.checkpoint.intent);
    for slice in &mut view.slices {
        slice.session_id = redact_text(&slice.session_id);
        slice.agent = slice.agent.as_deref().map(redact_text);
        slice.prompt_text = None;
        slice.evidence_path = None;
        slice.evidence_position = None;
        slice.cwd = None;
    }
    for validation in &mut view.validations {
        if let Some(command) = &validation.command {
            validation.command = Some(redact_text(command));
        }
        if let Some(evidence) = &validation.evidence_ref {
            validation.evidence_ref = Some(redact_text(evidence));
        }
        for path in &mut validation.target_paths {
            *path = redact_text(path);
        }
    }
    view
}

pub fn redact_text(value: &str) -> String {
    if contains_local_fs_path(value) {
        "redacted_local_path".into()
    } else {
        value.to_string()
    }
}

fn md_cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

fn opt_i64(value: Option<i64>) -> String {
    value.map(|item| item.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{
        CheckpointCommit, CheckpointSlice, CheckpointValidation, WorkCheckpoint,
    };

    fn sample_view() -> CheckpointView {
        CheckpointView {
            checkpoint: WorkCheckpoint {
                id: "wc_export".into(),
                project: "/tmp/project".into(),
                work_item_id: None,
                intent: "Add retry helper".into(),
                branch: Some("retry".into()),
                review_status: "confirmed".into(),
                created_at: 10,
                updated_at: 20,
                source: "native".into(),
                external_id: None,
                cwd: Some("/tmp/project".into()),
            },
            slices: vec![CheckpointSlice {
                session_id: "sess-1".into(),
                agent: Some("codex".into()),
                turn_id: None,
                turn_index: Some(0),
                prompt_text: Some("full transcript must not leak".into()),
                started_at: Some(10),
                ended_at: Some(20),
                evidence_path: Some("/home/dev/session.jsonl".into()),
                evidence_position: Some("1".into()),
                evidence_hash: None,
                cwd: Some("/tmp/project".into()),
            }],
            changes: vec![CheckpointChange {
                path: "src/retry.rs".into(),
                hunk_digest: None,
                blob_digest: None,
                symbol_name: Some("retry_payment".into()),
                stable_id: None,
                change_kind: Some("added".into()),
            }],
            validations: vec![CheckpointValidation {
                kind: "test".into(),
                command: Some("/tmp/project/scripts/run.sh".into()),
                check_identity: None,
                status: "passed".into(),
                target_paths: vec!["src/retry.rs".into()],
                recorded_at: Some(21),
                evidence_ref: Some("/Users/dev/out.txt".into()),
            }],
            commits: vec![CheckpointCommit {
                commit_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                repo: Some("/tmp/project".into()),
                confidence: "explicit".into(),
                confidence_reason: Some("commit message contains Harness-Session trailer".into()),
                trailer_key: Some("Harness-Session".into()),
                review_status: "confirmed".into(),
            }],
            pull_requests: vec![CheckpointPr {
                provider: "github".into(),
                pr_number: 12,
                pr_url: Some("https://example.test/pr/12".into()),
                title: Some("Retry helper".into()),
                state: Some("open".into()),
                head_branch: Some("retry".into()),
                base_branch: Some("main".into()),
                head_sha: None,
                merge_commit_sha: None,
                confidence: "explicit".into(),
                review_status: "confirmed".into(),
            }],
            audit: vec![CheckpointAudit {
                at: 20,
                actor: "local".into(),
                action: "confirmed".into(),
                detail: serde_json::json!({"from": "proposed"}),
            }],
        }
    }

    #[test]
    fn packet_omits_transcripts_and_redacts_local_paths() {
        let packet = packet_from_views(vec![sample_view()], false, 30);
        assert_eq!(packet.schema_version, PACKET_SCHEMA);
        let encoded = serde_json::to_string(&packet).unwrap();
        assert!(!encoded.contains("full transcript"));
        assert!(!encoded.contains("/tmp/project"));
        assert!(!encoded.contains("/home/dev"));
        assert!(!encoded.contains("/Users/dev"));
        assert_eq!(
            packet.checkpoints[0].validations[0].command.as_deref(),
            Some("redacted_local_path")
        );
        assert_eq!(packet.checkpoints[0].sessions[0].session_id, "sess-1");
        assert_eq!(packet.checkpoints[0].commits[0].method, "Harness-Session");
    }

    #[test]
    fn markdown_keeps_backticks_and_summarizes_graph() {
        let mut view = sample_view();
        view.checkpoint.intent = "Keep `retry_payment`".into();
        let packet = packet_from_views(vec![view], false, 30);
        let markdown = render_markdown(&packet);
        assert!(markdown.contains("Keep `retry_payment`"));
        assert!(markdown.contains("`src/retry.rs`"));
        assert!(markdown.contains("Harness-Session"));
        assert!(!markdown.contains("full transcript"));
        assert!(!markdown.contains("/tmp/project"));
    }

    #[test]
    fn redacts_embedded_absolute_paths_in_json_and_markdown() {
        for command in [
            "python /workspace/x/check.py",
            "/opt/tools/run.sh --fast",
            "cat /mnt/data/out.json",
            r"type C:\tools\out.json",
            "cat /secret.env",
            "python ~/check.py",
        ] {
            let mut view = sample_view();
            view.checkpoint.intent = format!("Run {command}");
            view.validations[0].command = Some(command.into());
            view.validations[0].evidence_ref = Some(command.into());
            let packet = packet_from_views(vec![view], false, 30);
            let encoded = serde_json::to_string(&packet).unwrap();
            let markdown = render_markdown(&packet);
            assert!(
                !encoded.contains("/workspace/")
                    && !encoded.contains("/opt/")
                    && !encoded.contains("/mnt/")
                    && !encoded.contains(r"C:\tools")
                    && !encoded.contains("/secret.env")
                    && !encoded.contains("~/check.py"),
                "{encoded}"
            );
            assert!(
                !markdown.contains("/workspace/")
                    && !markdown.contains("/opt/")
                    && !markdown.contains("/mnt/")
                    && !markdown.contains(r"C:\tools")
                    && !markdown.contains("/secret.env")
                    && !markdown.contains("~/check.py"),
                "{markdown}"
            );
            assert_eq!(
                packet.checkpoints[0].validations[0].command.as_deref(),
                Some("redacted_local_path")
            );
        }
    }

    #[test]
    fn markdown_escapes_table_pipes_without_escaping_backticks() {
        let mut view = sample_view();
        view.checkpoint.intent = "Keep `retry_payment` | retry".into();
        view.validations[0].command = Some("cargo test | tee out.txt".into());
        let packet = packet_from_views(vec![view], false, 30);
        let markdown = render_markdown(&packet);
        assert!(markdown.contains("Keep `retry_payment` \\| retry"));
        assert!(markdown.contains("cargo test \\| tee out.txt"));
    }

    #[test]
    fn redacts_local_session_ids_in_json_and_markdown() {
        let mut view = sample_view();
        view.slices[0].session_id = "/home/alice/session.jsonl".into();
        let packet = packet_from_views(vec![view], false, 30);
        let encoded = serde_json::to_string(&packet).unwrap();
        let markdown = render_markdown(&packet);
        assert!(!encoded.contains("/home/alice/session.jsonl"), "{encoded}");
        assert!(
            !markdown.contains("/home/alice/session.jsonl"),
            "{markdown}"
        );
        assert_eq!(
            packet.checkpoints[0].sessions[0].session_id,
            "redacted_local_path"
        );
    }

    #[test]
    fn export_keeps_urls_and_relative_paths() {
        let mut view = sample_view();
        view.checkpoint.intent = "See https://github.com/phodal/memora and src/main.rs".into();
        view.validations[0].command = Some("cargo test src/main.rs".into());
        view.pull_requests[0].pr_url = Some("https://github.com/phodal/memora/pull/63".into());
        let packet = packet_from_views(vec![view], false, 30);
        let encoded = serde_json::to_string(&packet).unwrap();
        let markdown = render_markdown(&packet);
        assert!(encoded.contains("https://github.com/phodal/memora"));
        assert!(encoded.contains("src/main.rs"));
        assert!(markdown.contains("https://github.com/phodal/memora"));
        assert!(markdown.contains("src/main.rs"));
        assert_eq!(
            packet.checkpoints[0].validations[0].command.as_deref(),
            Some("cargo test src/main.rs")
        );
    }
}
