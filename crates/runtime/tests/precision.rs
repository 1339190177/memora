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
    let checkpoint = service.checkpoint_create(
        CheckpointCreate {
            intent: "Touch retry".into(),
            sessions: vec!["sess-exact".into()],
            files: vec!["retry.rs".into()],
            ..Default::default()
        },
        "local",
        now + 3,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_change SET symbol_name='retry' WHERE checkpoint_id=?1",
        [&checkpoint.checkpoint.id],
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
    let report = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        23,
    )?;
    assert!(
        report
            .nodes
            .iter()
            .any(|node| node.kind == "decision" && node.key == anchored.to_string())
    );
    Ok(())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[cfg(feature = "code")]
fn stable_id_for(service: &MemoraService, path: &str, name: &str) -> Result<String> {
    Ok(service.connection().query_row(
        "SELECT s.stable_id FROM code_symbol s
         JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path=?2 AND s.name=?3
         ORDER BY s.stable_id LIMIT 1",
        rusqlite::params![service.project(), path, name],
        |row| row.get(0),
    )?)
}

#[cfg(feature = "code")]
#[test]
fn unknown_stable_id_does_not_select_another_symbol() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.engine().code_index().refresh()?;
    service.graph_sync(10)?;
    let err = service
        .graph_traverse(
            &TraverseRequest {
                stable_id: Some("compound-v1:missing.rs:function:absent".into()),
                path: Some("retry.rs".into()),
                name: Some("retry".into()),
                ..Default::default()
            },
            11,
        )
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("unknown code_symbol stable_id"),
        "{message}"
    );
    Ok(())
}

#[test]
fn checkpoint_sessions_resolve_by_identity_not_message_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;
    let now = now_secs();
    let linked = approve(
        &mut service,
        Kind::Episodic,
        "Please keep the retry helper bounded",
        now,
    )?;
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,'codex',?2,'1','user',?3,'hash-linked',1)",
        rusqlite::params![
            linked,
            dir.path()
                .join("sess-linked.jsonl")
                .to_string_lossy()
                .as_ref(),
            now.to_string()
        ],
    )?;
    let bait = approve(
        &mut service,
        Kind::Episodic,
        "See sess-linked.jsonl for the earlier retry notes",
        now + 1,
    )?;
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,'codex',?2,'1','user',?3,'hash-bait',1)",
        rusqlite::params![
            bait,
            dir.path()
                .join("other-session.jsonl")
                .to_string_lossy()
                .as_ref(),
            (now + 1).to_string()
        ],
    )?;
    let checkpoint = service.checkpoint_create(
        CheckpointCreate {
            intent: "Touch retry from linked session".into(),
            sessions: vec!["sess-linked.jsonl".into()],
            files: vec!["retry.rs".into()],
            ..Default::default()
        },
        "local",
        now + 2,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_change SET symbol_name='retry' WHERE checkpoint_id=?1",
        [&checkpoint.checkpoint.id],
    )?;
    let history = service.code_history("retry", now + 3)?;
    assert!(
        history
            .sessions
            .iter()
            .any(|item| item.memory_id == linked && item.match_kind == "exact"),
        "{:?}",
        history.sessions
    );
    assert!(
        history.sessions.iter().all(|item| item.memory_id != bait),
        "{:?}",
        history.sessions
    );
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn same_name_symbols_do_not_cross_match_exact_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "memora@example.com"]);
    git(dir.path(), &["config", "user.name", "Memora"]);
    fs::write(dir.path().join("a.rs"), "fn retry() {}\n").unwrap();
    fs::write(dir.path().join("b.rs"), "fn retry() {}\n").unwrap();
    git(dir.path(), &["add", "a.rs", "b.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "seed"]);
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.engine().code_index().refresh()?;
    let now = now_secs();
    let id_a = stable_id_for(&service, "a.rs", "retry")?;
    let id_b = stable_id_for(&service, "b.rs", "retry")?;
    assert_ne!(id_a, id_b);
    let decision_b = approve(&mut service, Kind::Decision, "Keep b.rs retry bounded", now)?;
    service.bind_locus(
        decision_b,
        &CodeLocus {
            path: "b.rs".into(),
            symbol_name: "retry".into(),
            stable_id: id_b.clone(),
            ..Default::default()
        },
    )?;
    let checkpoint = service.checkpoint_create(
        CheckpointCreate {
            intent: "Touch b retry".into(),
            sessions: vec!["sess-b.jsonl".into()],
            files: vec!["b.rs".into()],
            ..Default::default()
        },
        "local",
        now + 1,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_change SET symbol_name='retry', stable_id=?1 WHERE checkpoint_id=?2",
        rusqlite::params![id_b, checkpoint.checkpoint.id],
    )?;
    let history = service.code_history(&id_a, now + 2)?;
    assert!(
        history
            .decisions
            .iter()
            .all(|item| item.memory_id != decision_b),
        "{:?}",
        history.decisions
    );
    assert!(
        history
            .checkpoints
            .iter()
            .all(|item| item.id != checkpoint.checkpoint.id || item.match_kind != "exact"),
        "{:?}",
        history.checkpoints
    );
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn historical_stable_id_still_matches_after_index_refresh() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.engine().code_index().refresh()?;
    let now = now_secs();
    let retry_id = stable_id_for(&service, "retry.rs", "retry")?;
    let decision = approve(
        &mut service,
        Kind::Decision,
        "Keep the historical retry helper bounded",
        now,
    )?;
    service.bind_locus(
        decision,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            stable_id: retry_id.clone(),
            ..Default::default()
        },
    )?;
    service
        .connection()
        .execute("DELETE FROM code_symbol WHERE stable_id=?1", [&retry_id])?;
    let history = service.code_history(&retry_id, now + 1)?;
    assert!(
        history
            .decisions
            .iter()
            .any(|item| item.memory_id == decision && item.match_kind == "exact"),
        "{:?}",
        history.decisions
    );
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn same_file_checkpoint_for_another_symbol_is_not_exact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "memora@example.com"]);
    git(dir.path(), &["config", "user.name", "Memora"]);
    fs::write(
        dir.path().join("shared.rs"),
        "fn retry() {}\nfn work() { retry(); }\n",
    )
    .unwrap();
    git(dir.path(), &["add", "shared.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "seed"]);
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.engine().code_index().refresh()?;
    let now = now_secs();
    let retry_id = stable_id_for(&service, "shared.rs", "retry")?;
    let work_id = stable_id_for(&service, "shared.rs", "work")?;
    let checkpoint = service.checkpoint_create(
        CheckpointCreate {
            intent: "Touch work only".into(),
            files: vec!["shared.rs".into()],
            ..Default::default()
        },
        "local",
        now,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_change SET symbol_name='work', stable_id=?1 WHERE checkpoint_id=?2",
        rusqlite::params![work_id, checkpoint.checkpoint.id],
    )?;
    let history = service.code_history(&retry_id, now + 1)?;
    assert!(
        history
            .checkpoints
            .iter()
            .all(|item| item.id != checkpoint.checkpoint.id || item.match_kind != "exact"),
        "{:?}",
        history.checkpoints
    );
    Ok(())
}

#[test]
fn memory_locus_does_not_bleed_across_projects() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    init_repo(dir_a.path());
    init_repo(dir_b.path());
    fs::write(dir_a.path().join("common.rs"), "fn retry() {}\n").unwrap();
    git(dir_a.path(), &["add", "common.rs"]);
    git(dir_a.path(), &["commit", "-q", "-m", "common"]);
    let service_a = MemoraService::open(dir_a.path().join("center.sqlite3"), dir_a.path())?;
    #[cfg(feature = "code")]
    service_a.engine().code_index().refresh()?;
    let now = now_secs();
    let checkpoint = service_a.checkpoint_create(
        CheckpointCreate {
            intent: "Touch common in project A".into(),
            files: vec!["common.rs".into()],
            ..Default::default()
        },
        "local",
        now,
    )?;
    let project_b = dir_b.path().canonicalize()?;
    service_a.connection().execute(
        "INSERT INTO memory(project,fingerprint,kind,content,state,observed_at)
         VALUES(?1,'fp-b','decision','Project B retry locus','active',?2)",
        rusqlite::params![project_b.to_string_lossy().as_ref(), now],
    )?;
    let memory_b = service_a.connection().last_insert_rowid();
    service_a.connection().execute(
        "INSERT INTO memory_locus(memory_id,path,stable_id,symbol_name)
         VALUES(?1,'common.rs','','retry')",
        [memory_b],
    )?;
    let history = service_a.code_history("retry", now + 1)?;
    assert!(
        history
            .checkpoints
            .iter()
            .all(|item| item.id != checkpoint.checkpoint.id || item.match_kind != "exact"),
        "{:?}",
        history.checkpoints
    );
    Ok(())
}

#[test]
fn ineligible_memories_stay_out_of_graph_and_anchored_results() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;
    let pending = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Pending retry decision must stay hidden".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        10,
    )?;
    service.bind_locus(
        pending,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let rejected = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Rejected retry decision must stay hidden".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        12,
    )?;
    service.review(rejected, Review::Reject, "local", 13)?;
    service.bind_locus(
        rejected,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let withdrawn = approve(
        &mut service,
        Kind::Decision,
        "Withdrawn retry decision must stay hidden",
        14,
    )?;
    service.bind_locus(
        withdrawn,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    service
        .connection()
        .execute("UPDATE evidence SET live=0 WHERE memory_id=?", [withdrawn])?;
    service.graph_sync(16)?;
    #[cfg(feature = "code")]
    {
        let report = service.graph_traverse(
            &TraverseRequest {
                path: Some("retry.rs".into()),
                name: Some("retry".into()),
                depth: Some(2),
                ..Default::default()
            },
            17,
        )?;
        for hidden in [pending, rejected, withdrawn] {
            assert!(
                report
                    .nodes
                    .iter()
                    .all(|node| node.key != hidden.to_string()),
                "leaked {hidden} in {:?}",
                report.nodes
            );
            assert!(
                report
                    .nodes
                    .iter()
                    .all(|node| !node.label.contains("must stay hidden")),
                "{:?}",
                report.nodes
            );
        }
    }
    let hits = service.anchored(Some("retry.rs"), None, Some("retry"), true, 18)?;
    assert!(
        hits.iter()
            .all(|hit| ![pending, rejected, withdrawn].contains(&hit.memory_id)),
        "{hits:?}"
    );
    Ok(())
}

#[test]
fn node_kind_filter_keeps_matches_behind_other_kinds() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;
    let decision = approve(
        &mut service,
        Kind::Decision,
        "Keep retry bounded under load",
        10,
    )?;
    service.bind_locus(
        decision,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    for index in 0..12 {
        service.checkpoint_create(
            CheckpointCreate {
                intent: format!("noise {index}"),
                files: vec![format!("noise-{index}.rs")],
                ..Default::default()
            },
            "local",
            20 + index,
        )?;
        service.connection().execute(
            "INSERT INTO work_checkpoint_change(checkpoint_id,project,path)
             SELECT id, project, 'retry.rs' FROM work_checkpoint WHERE intent=?1",
            [format!("noise {index}")],
        )?;
    }
    service.graph_sync(40)?;
    let report = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            depth: Some(2),
            limit: Some(3),
            node_kinds: vec!["decision".into()],
            ..Default::default()
        },
        41,
    )?;
    assert!(
        report
            .nodes
            .iter()
            .any(|node| node.kind == "decision" && node.key == decision.to_string()),
        "{:?}",
        report.nodes
    );
    Ok(())
}
