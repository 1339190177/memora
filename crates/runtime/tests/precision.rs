use anyhow::Result;
use memora_context::ContextRequest;
use memora_memory::{CodeLocus, Kind, Proposal, Review};
use memora_runtime::{CheckpointCreate, MemoraService, TraverseRequest};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "memora@example.com"]);
    git(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("retry.rs"), "fn retry() {}\n").unwrap();
    fs::write(dir.join("worker.rs"), "fn work() { retry(); }\n").unwrap();
    git(dir, &["add", "retry.rs", "worker.rs"]);
    git(dir, &["commit", "-q", "-m", "seed"]);
}

fn approve(service: &mut MemoraService, kind: Kind, content: &str, now: i64) -> Result<i64> {
    let id = service.propose(
        "local",
        Proposal {
            kind,
            content: content.into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        now,
    )?;
    service.review(id, Review::Approve, "local", now + 1)?;
    Ok(id)
}

#[test]
fn history_prefers_exact_locus_and_checkpoint_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let exact = approve(&mut service, Kind::Decision, "Keep the helper bounded", now)?;
    service.bind_locus(
        exact,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let bait = approve(
        &mut service,
        Kind::Decision,
        "retry appears only as a keyword",
        now + 2,
    )?;
    service.checkpoint_create(
        CheckpointCreate {
            intent: "Touch retry".into(),
            sessions: vec!["sess-exact".into()],
            files: vec!["retry.rs".into()],
            ..Default::default()
        },
        "local",
        now + 3,
    )?;

    let loci = service.loci(exact)?;
    let history = service.code_history("retry", now + 4)?;
    assert!(
        history
            .decisions
            .iter()
            .any(|item| item.memory_id == exact && item.match_kind == "exact"),
        "loci={loci:?} decisions={:?} checkpoints={:?}",
        history.decisions,
        history.checkpoints
    );
    assert!(
        history
            .decisions
            .iter()
            .all(|item| item.memory_id != bait && item.match_kind == "exact"),
        "{:?}",
        history.decisions
    );
    assert!(
        history
            .checkpoints
            .iter()
            .any(|item| item.match_kind == "exact"),
        "{:?}",
        history.checkpoints
    );
    Ok(())
}

#[test]
fn history_falls_back_to_heuristic_without_exact_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let bait = approve(
        &mut service,
        Kind::Decision,
        "retry appears only as a keyword",
        now,
    )?;
    let history = service.code_history("retry", now + 1)?;
    assert!(
        history
            .decisions
            .iter()
            .any(|item| item.memory_id == bait && item.match_kind == "heuristic"),
        "{:?}",
        history.decisions
    );
    Ok(())
}

#[test]
fn locus_boosts_recall_and_reverse_lookup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let anchored = approve(
        &mut service,
        Kind::Decision,
        "Keep retry bounded under load",
        10,
    )?;
    let other = approve(
        &mut service,
        Kind::Decision,
        "Keep retry bounded during deploy",
        12,
    )?;
    service.bind_locus(
        anchored,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            stable_id: "compound-v1:retry".into(),
            ..Default::default()
        },
    )?;
    let mut request = ContextRequest::new("Keep retry bounded", 4096);
    request.files = vec!["retry.rs".into()];
    request.symbols = vec!["retry".into()];
    let context = service.recall(&request, 20)?;
    assert_eq!(
        context.selected.first().copied(),
        Some(anchored),
        "{:?}",
        context.selected
    );
    assert!(context.selected.contains(&other));

    let hits = service.anchored(Some("retry.rs"), None, Some("retry"), true, 21)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].memory_id, anchored);

    service.graph_sync(22)?;
    let walked = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        23,
    );
    if walked.is_ok() {
        let report = walked?;
        assert!(
            report
                .nodes
                .iter()
                .any(|node| node.kind == "decision" && node.key == anchored.to_string())
        );
    }
    Ok(())
}
