use anyhow::Result;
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
    git(dir, &["add", "retry.rs"]);
    git(dir, &["commit", "-q", "-m", "seed"]);
}

fn record_change(
    service: &MemoraService,
    intent: &str,
    session: &str,
    stable_id: &str,
    now: i64,
) -> Result<String> {
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: intent.into(),
            sessions: vec![session.into()],
            files: vec!["retry.rs".into()],
            ..Default::default()
        },
        "local",
        now,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_change
         SET symbol_name='retry', stable_id=?1
         WHERE checkpoint_id=?2",
        rusqlite::params![stable_id, view.checkpoint.id],
    )?;
    Ok(view.checkpoint.id)
}

fn seed_symbol(service: &MemoraService) -> Result<String> {
    #[cfg(feature = "code")]
    {
        service.engine().code_index().refresh()?;
        Ok(service.connection().query_row(
            "SELECT s.stable_id FROM code_symbol s
             JOIN code_file f ON f.id=s.file
             WHERE f.project=?1 AND f.path='retry.rs' AND s.name='retry'
             ORDER BY s.stable_id LIMIT 1",
            [service.project()],
            |row| row.get(0),
        )?)
    }
    #[cfg(not(feature = "code"))]
    {
        let _ = service;
        Ok("compound-v1:retry".into())
    }
}

#[test]
fn recurring_checkpoint_pattern_creates_one_pending_candidate_with_evidence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let first = record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    let second = record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;

    let report = service.distill_patterns(12)?;
    let candidates: Vec<_> = report
        .candidates
        .iter()
        .filter(|item| item.pattern == "recurring_change")
        .collect();
    assert_eq!(candidates.len(), 1, "{:?}", report.candidates);
    let candidate = candidates[0];
    assert_eq!(candidate.state, "pending");
    assert!(candidate.evidence.checkpoints.contains(&first));
    assert!(candidate.evidence.checkpoints.contains(&second));
    assert!(candidate.evidence.sessions.contains(&"sess-a".into()));
    assert!(candidate.evidence.sessions.contains(&"sess-b".into()));
    assert_eq!(candidate.evidence.path, "retry.rs");
    assert_eq!(candidate.evidence.symbol_name, "retry");
    assert_eq!(candidate.evidence.stable_id, stable_id);

    let stored: String = service.connection().query_row(
        "SELECT state FROM memory WHERE id=?",
        [candidate.id],
        |row| row.get(0),
    )?;
    assert_eq!(stored, "pending");
    Ok(())
}

#[test]
fn distillation_is_idempotent_on_unchanged_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;

    let first = service.distill_patterns(12)?;
    let second = service.distill_patterns(13)?;
    assert_eq!(first.candidates.len(), second.candidates.len());
    assert_eq!(
        first
            .candidates
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        second
            .candidates
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(second.created, 0);
    let count: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory WHERE project=? AND topic LIKE 'distill:%'",
        [service.project()],
        |row| row.get(0),
    )?;
    assert_eq!(count, first.candidates.len() as i64);
    Ok(())
}

#[test]
fn conflicting_candidate_records_supersede_without_confirming_or_deleting() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let confirmed = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Do not change retry".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        8,
    )?;
    service.review(confirmed, Review::Approve, "local", 9)?;
    service.bind_locus(
        confirmed,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            stable_id: stable_id.clone(),
            ..Default::default()
        },
    )?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;

    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");
    assert_eq!(candidate.state, "pending");
    assert_eq!(candidate.replaces, Some(confirmed));
    assert_eq!(candidate.conflict, Some(confirmed));

    let old_state: String = service.connection().query_row(
        "SELECT state FROM memory WHERE id=?",
        [confirmed],
        |row| row.get(0),
    )?;
    assert_eq!(old_state, "active");
    let remaining: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory WHERE id IN (?1, ?2)",
        rusqlite::params![confirmed, candidate.id],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 2);

    service.graph_sync(13)?;
    let walked = service.graph_traverse(
        &TraverseRequest {
            stable_id: Some(stable_id.clone()),
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        14,
    )?;
    assert!(
        walked
            .edges
            .iter()
            .any(|edge| { edge.kind == "SUPERSEDES" || edge.kind == "CONFLICTS_WITH" }),
        "{:?}",
        walked.edges
    );

    service.review(candidate.id, Review::Approve, "local", 15)?;
    let approved: String = service.connection().query_row(
        "SELECT state FROM memory WHERE id=?",
        [candidate.id],
        |row| row.get(0),
    )?;
    let superseded: String = service.connection().query_row(
        "SELECT state FROM memory WHERE id=?",
        [confirmed],
        |row| row.get(0),
    )?;
    assert_eq!(approved, "active");
    assert_eq!(superseded, "superseded");
    let still_there: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory WHERE id=?",
        [confirmed],
        |row| row.get(0),
    )?;
    assert_eq!(still_there, 1);
    Ok(())
}

#[test]
fn distillation_does_not_leak_across_projects() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    init_repo(dir_a.path());
    init_repo(dir_b.path());
    let db = dir_a.path().join("shared.sqlite3");
    let mut service_a = MemoraService::open(&db, dir_a.path())?;
    let mut service_b = MemoraService::open(&db, dir_b.path())?;
    let stable_a = seed_symbol(&service_a)?;
    record_change(&service_a, "Touch retry once", "sess-a", &stable_a, 10)?;
    record_change(&service_a, "Touch retry twice", "sess-b", &stable_a, 11)?;
    service_a.distill_patterns(12)?;

    let report_b = service_b.distill_patterns(13)?;
    assert!(report_b.candidates.is_empty(), "{:?}", report_b.candidates);
    let listed_b = service_b.distill_candidates(None, 14)?;
    assert!(listed_b.is_empty(), "{listed_b:?}");
    let listed_a = service_a.distill_candidates(None, 15)?;
    assert!(!listed_a.is_empty());
    Ok(())
}

#[test]
fn graph_traversal_from_symbol_reaches_candidate_and_evidence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let first = record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    let second = record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");

    let walked = service.graph_traverse(
        &TraverseRequest {
            stable_id: Some(stable_id),
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            limit: Some(64),
            ..Default::default()
        },
        13,
    )?;
    assert!(
        walked
            .nodes
            .iter()
            .any(|node| node.key == candidate.id.to_string()),
        "{:?}",
        walked.nodes
    );
    assert!(
        walked
            .nodes
            .iter()
            .any(|node| node.kind == "checkpoint" && node.key == first),
        "{:?}",
        walked.nodes
    );
    assert!(
        walked
            .nodes
            .iter()
            .any(|node| node.kind == "checkpoint" && node.key == second),
        "{:?}",
        walked.nodes
    );
    assert!(
        walked
            .nodes
            .iter()
            .any(|node| node.kind == "session" && node.key == "sess-a"),
        "{:?}",
        walked.nodes
    );
    assert!(
        walked
            .nodes
            .iter()
            .filter(|node| node.key == candidate.id.to_string())
            .all(|node| !node.label.contains(&candidate.content)),
        "{:?}",
        walked.nodes
    );
    Ok(())
}

#[test]
fn ineligible_distilled_memories_stay_hidden() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate")
        .id;

    let pending_hits =
        service.anchored(Some("retry.rs"), Some(&stable_id), Some("retry"), true, 13)?;
    assert!(
        pending_hits.iter().all(|hit| hit.memory_id != candidate),
        "{pending_hits:?}"
    );

    service.review(candidate, Review::Reject, "local", 14)?;
    service.graph_sync(15)?;
    let walked = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        16,
    )?;
    assert!(
        walked
            .nodes
            .iter()
            .all(|node| node.key != candidate.to_string()),
        "{:?}",
        walked.nodes
    );
    assert!(
        walked
            .nodes
            .iter()
            .all(|node| !node.label.contains("Recurring change")),
        "{:?}",
        walked.nodes
    );

    let withdrawn = service.distill_patterns(17)?;
    let again = withdrawn
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("rejected candidate is reused, not duplicated");
    assert_eq!(again.id, candidate);
    assert_eq!(again.state, "rejected");
    Ok(())
}

#[test]
fn repeated_validation_failures_and_decisions_are_distilled() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let first = record_change(&service, "Fail retry once", "sess-a", &stable_id, 10)?;
    let second = record_change(&service, "Fail retry twice", "sess-b", &stable_id, 11)?;
    for (checkpoint, at) in [(&first, 10), (&second, 11)] {
        service.connection().execute(
            "INSERT INTO work_checkpoint_validation(
                checkpoint_id,project,kind,command,status,target_paths,recorded_at)
             VALUES(?1,?2,'test','cargo test','failed','[\"retry.rs\"]',?3)",
            rusqlite::params![checkpoint, service.project(), at],
        )?;
    }
    for (content, at) in [
        ("Retry must stay bounded", 4),
        ("Do not widen retry without a test", 6),
    ] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Constraint,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
    }

    let report = service.distill_patterns(12)?;
    assert!(
        report
            .candidates
            .iter()
            .any(|item| item.pattern == "validation_failure" && item.state == "pending"),
        "{:?}",
        report.candidates
    );
    assert!(
        report
            .candidates
            .iter()
            .any(|item| item.pattern == "repeated_decision" && item.state == "pending"),
        "{:?}",
        report.candidates
    );
    Ok(())
}

#[test]
fn pending_decisions_are_not_repeated_decision_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    for (content, at) in [("Pending retry one", 4), ("Pending retry two", 6)] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
    }
    let report = service.distill_patterns(12)?;
    assert!(
        report
            .candidates
            .iter()
            .all(|item| item.pattern != "repeated_decision"),
        "{:?}",
        report.candidates
    );
    Ok(())
}

#[test]
fn rejected_source_decision_hides_repeated_decision_candidate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let mut sources = Vec::new();
    for (content, at) in [("Approved retry one", 4), ("Approved retry two", 6)] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
        sources.push(id);
    }
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "repeated_decision")
        .expect("candidate");
    let support: i64 = service.connection().query_row(
        "SELECT count(*) FROM support WHERE summary=?",
        [candidate.id],
        |row| row.get(0),
    )?;
    assert_eq!(support, 2);
    service.review(sources[0], Review::Revoke, "local", 13)?;
    let listed = service.distill_candidates(Some(candidate.id), 14)?;
    assert_eq!(listed[0].state, "stale");
    assert!(
        service
            .review(candidate.id, Review::Approve, "local", 15)
            .is_err()
    );
    service.graph_sync(16)?;
    let walked = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        17,
    )?;
    assert!(
        walked
            .nodes
            .iter()
            .all(|node| node.key != candidate.id.to_string()),
        "{:?}",
        walked.nodes
    );
    Ok(())
}

#[test]
fn validation_targets_do_not_attach_unrelated_changed_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    fs::write(dir.path().join("other.rs"), "fn other() {}\n").unwrap();
    git(dir.path(), &["add", "other.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "other"]);
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    for (intent, session, at) in [("Fail once", "sess-a", 10), ("Fail twice", "sess-b", 11)] {
        let view = service.checkpoint_create(
            CheckpointCreate {
                intent: intent.into(),
                sessions: vec![session.into()],
                files: vec!["retry.rs".into(), "other.rs".into()],
                ..Default::default()
            },
            "local",
            at,
        )?;
        service.connection().execute(
            "UPDATE work_checkpoint_change SET symbol_name='retry', stable_id=?1
             WHERE checkpoint_id=?2 AND path='retry.rs'",
            rusqlite::params![stable_id, view.checkpoint.id],
        )?;
        service.connection().execute(
            "INSERT INTO work_checkpoint_validation(
                checkpoint_id,project,kind,command,status,target_paths,recorded_at)
             VALUES(?1,?2,'test','cargo test','failed','[\"retry.rs\"]',?3)",
            rusqlite::params![view.checkpoint.id, service.project(), at],
        )?;
    }
    let report = service.distill_patterns(12)?;
    let failures: Vec<_> = report
        .candidates
        .iter()
        .filter(|item| item.pattern == "validation_failure")
        .collect();
    assert_eq!(failures.len(), 1, "{:?}", report.candidates);
    assert_eq!(failures[0].evidence.path, "retry.rs");
    Ok(())
}

#[test]
fn distilled_candidate_verify_does_not_treat_typed_refs_as_missing_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");
    let verdict = service
        .verify("local", 13)?
        .memories
        .into_iter()
        .find(|item| item.id == candidate.id)
        .expect("verdict");
    assert_ne!(format!("{:?}", verdict.state), "Orphaned", "{verdict:?}");
    assert!(
        verdict
            .reasons
            .iter()
            .all(|reason| !reason.contains("pattern:") && !reason.contains("checkpoint:")),
        "{verdict:?}"
    );
    Ok(())
}

#[test]
fn case_distinct_paths_keep_distinct_candidates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "memora@example.com"]);
    git(dir.path(), &["config", "user.name", "Memora"]);
    fs::write(dir.path().join("Foo.rs"), "fn foo() {}\n").unwrap();
    fs::write(dir.path().join("foo.rs"), "fn foo() {}\n").unwrap();
    git(dir.path(), &["add", "Foo.rs", "foo.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "seed"]);
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    for (file, session, at) in [
        ("Foo.rs", "sess-a", 10),
        ("Foo.rs", "sess-b", 11),
        ("foo.rs", "sess-c", 12),
        ("foo.rs", "sess-d", 13),
    ] {
        service.checkpoint_create(
            CheckpointCreate {
                intent: format!("Touch {file}"),
                sessions: vec![session.into()],
                files: vec![file.into()],
                ..Default::default()
            },
            "local",
            at,
        )?;
    }
    let report = service.distill_patterns(14)?;
    let paths: Vec<_> = report
        .candidates
        .iter()
        .filter(|item| item.pattern == "recurring_change")
        .map(|item| item.evidence.path.clone())
        .collect();
    assert!(paths.contains(&"Foo.rs".into()), "{paths:?}");
    assert!(paths.contains(&"foo.rs".into()), "{paths:?}");
    Ok(())
}

#[test]
fn opencode_sessions_use_position_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    for (content, session, at) in [
        ("OpenCode retry one", "ses_aaa", 4),
        ("OpenCode retry two", "ses_bbb", 6),
    ] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
        service.connection().execute(
            "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
             VALUES(?1,'opencode','/tmp/opencode.db',?2,'user',NULL,'hash',1)",
            rusqlite::params![id, format!("{session}:msg")],
        )?;
    }
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "repeated_decision")
        .expect("candidate");
    assert!(candidate.evidence.sessions.contains(&"ses_aaa".into()));
    assert!(candidate.evidence.sessions.contains(&"ses_bbb".into()));
    assert!(
        !candidate
            .evidence
            .sessions
            .iter()
            .any(|item| item == "opencode.db")
    );
    Ok(())
}

#[test]
fn compatible_confirmed_memories_on_the_same_locus_are_not_conflicts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    for (content, at) in [
        ("Keep retry bounded under load", 4),
        ("Retry logs should include the attempt count", 6),
    ] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
    }
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");
    assert_eq!(candidate.conflict, None, "{candidate:?}");
    assert_eq!(candidate.replaces, None, "{candidate:?}");
    Ok(())
}

#[test]
fn missing_symbol_ref_fails_verify_even_when_the_file_has_another_locus() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,'distill','symbol:missing-symbol','retry.rs','symbol',NULL,?2,1)",
        rusqlite::params![
            candidate.id,
            blake3::hash(b"symbol:missing-symbol").to_hex().as_str()
        ],
    )?;
    let verdict = service
        .verify("local", 13)?
        .memories
        .into_iter()
        .find(|item| item.id == candidate.id)
        .expect("verdict");
    assert_ne!(
        verdict.state,
        memora_runtime::VerifyState::Verified,
        "{verdict:?}"
    );
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("symbol")),
        "{verdict:?}"
    );
    Ok(())
}

#[test]
fn missing_session_and_symbol_refs_fail_verify() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    record_change(&service, "Touch retry once", "sess-a", &stable_id, 10)?;
    record_change(&service, "Touch retry twice", "sess-b", &stable_id, 11)?;
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "recurring_change")
        .expect("candidate");
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,'distill','session:missing-session','missing-session','session',NULL,?2,1)",
        rusqlite::params![
            candidate.id,
            blake3::hash(b"session:missing-session").to_hex().as_str()
        ],
    )?;
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,'distill','symbol:missing-symbol','retry.rs','symbol',NULL,?2,1)",
        rusqlite::params![
            candidate.id,
            blake3::hash(b"symbol:missing-symbol").to_hex().as_str()
        ],
    )?;
    let verdict = service
        .verify("local", 13)?
        .memories
        .into_iter()
        .find(|item| item.id == candidate.id)
        .expect("verdict");
    assert_ne!(
        verdict.state,
        memora_runtime::VerifyState::Verified,
        "{verdict:?}"
    );
    assert!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.contains("session") || reason.contains("symbol")),
        "{verdict:?}"
    );
    Ok(())
}

#[test]
fn reopened_source_does_not_resurface_distilled_candidate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let mut sources = Vec::new();
    for (content, at) in [("Approved retry one", 4), ("Approved retry two", 6)] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
        sources.push(id);
    }
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "repeated_decision")
        .expect("candidate")
        .id;
    service.review(candidate, Review::Reject, "local", 13)?;
    service.review(sources[0], Review::Revoke, "local", 14)?;
    service.review(sources[0], Review::Reopen, "local", 15)?;
    let listed = service.distill_candidates(Some(candidate), 16)?;
    assert_eq!(listed[0].state, "rejected");
    let again = service.distill_patterns(17)?;
    let reused = again
        .candidates
        .iter()
        .find(|item| item.id == candidate)
        .expect("reused");
    assert_eq!(reused.state, "rejected");
    assert!(
        service
            .review(candidate, Review::Approve, "local", 18)
            .is_err()
    );

    let pending = service.distill_patterns(19)?;
    let _ = pending;
    service.review(sources[0], Review::Approve, "local", 20)?;
    let visible = service.distill_candidates(Some(candidate), 21)?;
    assert_eq!(visible[0].state, "rejected");
    Ok(())
}

#[test]
fn reopened_source_keeps_pending_candidate_stale_until_reconfirmed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let mut sources = Vec::new();
    for (content, at) in [("Approved retry one", 4), ("Approved retry two", 6)] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
        sources.push(id);
    }
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "repeated_decision")
        .expect("candidate")
        .id;
    service.review(sources[0], Review::Revoke, "local", 13)?;
    service.review(sources[0], Review::Reopen, "local", 14)?;
    let listed = service.distill_candidates(Some(candidate), 15)?;
    assert_eq!(listed[0].state, "stale");
    assert!(
        service
            .review(candidate, Review::Approve, "local", 16)
            .is_err()
    );
    service.review(sources[0], Review::Approve, "local", 17)?;
    let restored = service.distill_candidates(Some(candidate), 18)?;
    assert_eq!(restored[0].state, "pending");
    Ok(())
}

#[test]
fn reopened_source_hides_approved_distilled_memory_from_recall_and_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let mut service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let stable_id = seed_symbol(&service)?;
    let mut sources = Vec::new();
    for (content, at) in [("Approved retry one", 4), ("Approved retry two", 6)] {
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: content.into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            at,
        )?;
        service.review(id, Review::Approve, "local", at + 1)?;
        service.bind_locus(
            id,
            &CodeLocus {
                path: "retry.rs".into(),
                symbol_name: "retry".into(),
                stable_id: stable_id.clone(),
                ..Default::default()
            },
        )?;
        sources.push(id);
    }
    let report = service.distill_patterns(12)?;
    let candidate = report
        .candidates
        .iter()
        .find(|item| item.pattern == "repeated_decision")
        .expect("candidate")
        .id;
    service.review(candidate, Review::Approve, "local", 13)?;
    let recalled = service.recall(
        &memora_context::ContextRequest::new("Repeated decisions or constraints", 4096),
        14,
    )?;
    assert!(recalled.selected.contains(&candidate), "{recalled:?}");
    service.review(sources[0], Review::Revoke, "local", 15)?;
    service.review(sources[0], Review::Reopen, "local", 16)?;
    let listed = service.distill_candidates(Some(candidate), 17)?;
    assert_eq!(listed[0].state, "stale");
    let hidden = service.recall(
        &memora_context::ContextRequest::new("Repeated decisions or constraints", 4096),
        18,
    )?;
    assert!(!hidden.selected.contains(&candidate), "{hidden:?}");
    service.graph_sync(19)?;
    let walked = service.graph_traverse(
        &TraverseRequest {
            path: Some("retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        20,
    )?;
    assert!(
        walked
            .nodes
            .iter()
            .all(|node| node.key != candidate.to_string()),
        "{:?}",
        walked.nodes
    );
    Ok(())
}
