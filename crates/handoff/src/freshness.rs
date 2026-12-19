use crate::git::{detect_branch, detect_head, dirty_paths, is_ancestor, resolve_commit};
use crate::model::Handoff;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessStatus {
    Aligned,
    Behind,
    Ahead,
    Diverged,
    Dirty,
    BranchMismatch,
    MissingCommit,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceReport {
    pub status: FreshnessStatus,
    pub local_branch: Option<String>,
    pub local_head: Option<String>,
    pub expected_branch: Option<String>,
    pub expected_head: Option<String>,
    pub expected_base: Option<String>,
    pub dirty_files: Vec<String>,
    pub notes: Vec<String>,
}

pub fn inspect_workspace(repo: &Path, handoff: &Handoff) -> Result<WorkspaceReport> {
    let local_branch = detect_branch(repo)?;
    let local_head = detect_head(repo)?;
    let mut notes = Vec::new();
    let dirty_files = match dirty_paths(repo, &handoff.changed_files) {
        Ok(files) => files,
        Err(error) => {
            notes.push(format!("workspace dirty check failed: {error}"));
            return Ok(WorkspaceReport {
                status: FreshnessStatus::Unknown,
                local_branch,
                local_head,
                expected_branch: handoff.git_branch.clone(),
                expected_head: handoff.head_commit.clone(),
                expected_base: handoff.base_commit.clone(),
                dirty_files: Vec::new(),
                notes,
            });
        }
    };

    if local_head.is_none() {
        notes.push("local Git HEAD is unavailable".into());
        return Ok(WorkspaceReport {
            status: FreshnessStatus::Unknown,
            local_branch,
            local_head,
            expected_branch: handoff.git_branch.clone(),
            expected_head: handoff.head_commit.clone(),
            expected_base: handoff.base_commit.clone(),
            dirty_files,
            notes,
        });
    }

    let local_head_value = local_head.clone().unwrap_or_default();
    if let Some(expected_branch) = &handoff.git_branch
        && local_branch.as_deref() != Some(expected_branch.as_str())
    {
        notes.push(format!(
            "local branch {:?} does not match handoff branch {expected_branch}",
            local_branch
        ));
        return Ok(report(
            FreshnessStatus::BranchMismatch,
            local_branch,
            local_head,
            handoff,
            dirty_files,
            notes,
        ));
    }

    if let Some(head_commit) = &handoff.head_commit {
        let Some(resolved_head) = resolve_commit(repo, head_commit)? else {
            notes.push(format!(
                "handoff head commit {head_commit} is not present in the local repository"
            ));
            return Ok(report(
                FreshnessStatus::MissingCommit,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        };
        if local_head_value != resolved_head {
            let local_is_ancestor = is_ancestor(repo, &local_head_value, &resolved_head)?;
            let head_is_ancestor = is_ancestor(repo, &resolved_head, &local_head_value)?;
            let status = match (local_is_ancestor, head_is_ancestor) {
                (true, false) => {
                    notes.push(format!(
                        "local HEAD {local_head_value} is behind handoff head {head_commit}"
                    ));
                    FreshnessStatus::Behind
                }
                (false, true) => {
                    notes.push(format!(
                        "local HEAD {local_head_value} is ahead of handoff head {head_commit}"
                    ));
                    FreshnessStatus::Ahead
                }
                _ => {
                    notes.push(format!(
                        "local HEAD {local_head_value} has diverged from handoff head {head_commit}"
                    ));
                    FreshnessStatus::Diverged
                }
            };
            return Ok(report(
                status,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        }
    }

    if let Some(base_commit) = &handoff.base_commit {
        let Some(resolved_base) = resolve_commit(repo, base_commit)? else {
            notes.push(format!(
                "handoff base commit {base_commit} is not present in the local repository"
            ));
            return Ok(report(
                FreshnessStatus::MissingCommit,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        };
        if !is_ancestor(repo, &resolved_base, &local_head_value)? {
            notes.push(format!(
                "local HEAD does not contain handoff base commit {base_commit}"
            ));
            return Ok(report(
                FreshnessStatus::Diverged,
                local_branch,
                local_head,
                handoff,
                dirty_files,
                notes,
            ));
        }
    }

    if !dirty_files.is_empty() {
        notes.push("changed files have uncommitted local modifications".into());
        return Ok(report(
            FreshnessStatus::Dirty,
            local_branch,
            local_head,
            handoff,
            dirty_files,
            notes,
        ));
    }

    notes.push("local workspace matches the handoff Git boundary".into());
    Ok(report(
        FreshnessStatus::Aligned,
        local_branch,
        local_head,
        handoff,
        dirty_files,
        notes,
    ))
}

fn report(
    status: FreshnessStatus,
    local_branch: Option<String>,
    local_head: Option<String>,
    handoff: &Handoff,
    dirty_files: Vec<String>,
    notes: Vec<String>,
) -> WorkspaceReport {
    WorkspaceReport {
        status,
        local_branch,
        local_head,
        expected_branch: handoff.git_branch.clone(),
        expected_head: handoff.head_commit.clone(),
        expected_base: handoff.base_commit.clone(),
        dirty_files,
        notes,
    }
}
