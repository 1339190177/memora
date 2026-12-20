use anyhow::Result;
use memora_runtime::{CheckpointCreate, MemoraService};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    git_env(dir, args, &[]);
}

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {:?} failed", args);
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "memora@example.com"]);
    git(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("work.rs"), "fn work() {}\n").unwrap();
    git(dir, &["add", "work.rs"]);
    git_env(
        dir,
        &["commit", "-q", "-m", "seed"],
        &[
            ("GIT_AUTHOR_DATE", "1700000000 +0000"),
            ("GIT_COMMITTER_DATE", "1700000000 +0000"),
        ],
    );
}

fn commit_file(dir: &Path, path: &str, body: &str, message: &str, timestamp: i64) -> String {
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(dir.join(parent)).unwrap();
    }
    fs::write(dir.join(path), body).unwrap();
    git(dir, &["add", path]);
    let stamp = format!("{timestamp} +0000");
    git_env(
        dir,
        &["commit", "-q", "-m", message],
        &[
            ("GIT_AUTHOR_DATE", stamp.as_str()),
            ("GIT_COMMITTER_DATE", stamp.as_str()),
        ],
    );
    git_stdout(dir, &["rev-parse", "HEAD"])
}

struct Episode<'a> {
    intent: &'a str,
    session: &'a str,
    file: &'a str,
    cwd: Option<&'a str>,
    started: i64,
    ended: i64,
}

fn create_checkpoint(service: &MemoraService, episode: Episode<'_>) -> Result<String> {
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: episode.intent.into(),
            sessions: vec![episode.session.into()],
            files: vec![episode.file.into()],
            prompt: Some(episode.intent.into()),
            ..Default::default()
        },
        "local",
        episode.started,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_slice SET started_at=?, ended_at=?, cwd=? WHERE checkpoint_id=?",
        rusqlite::params![
            episode.started,
            episode.ended,
            episode.cwd,
            view.checkpoint.id
        ],
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint SET cwd=?, created_at=?, updated_at=? WHERE id=?",
        rusqlite::params![
            episode.cwd,
            episode.started,
            episode.ended,
            view.checkpoint.id
        ],
    )?;
    Ok(view.checkpoint.id)
}

#[test]
fn checkpoint_round_trip_covers_intent_session_change_validation_commit_and_pr() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let sha = commit_file(
        dir.path(),
        "src/retry.rs",
        "fn retry_payment() {}\n",
        "Add retry helper",
        1_700_000_100,
    );
    let db = dir.path().join("center.sqlite3");
    let service = MemoraService::open(&db, dir.path())?;
    let created = service.checkpoint_create(
        CheckpointCreate {
            intent: "Add retry helper".into(),
            sessions: vec!["sess-retry".into()],
            files: vec!["src/retry.rs".into()],
            commits: vec![sha.clone()],
            pull_requests: vec![17],
            validations: vec!["test:passed:cargo test".into()],
            prompt: Some("Please add a retry helper".into()),
            ..Default::default()
        },
        "local",
        1_700_000_120,
    )?;
    assert_eq!(created.checkpoint.review_status, "proposed");
    assert_eq!(created.checkpoint.source, "native");
    assert!(!created.slices.is_empty());
    assert!(
        created
            .changes
            .iter()
            .any(|change| change.path == "src/retry.rs")
    );
    assert_eq!(created.validations[0].status, "passed");
    assert_eq!(created.commits[0].commit_sha, sha);
    assert_eq!(created.pull_requests[0].pr_number, 17);
    #[cfg(feature = "code")]
    assert!(
        created
            .changes
            .iter()
            .any(|change| change.symbol_name.as_deref() == Some("retry_payment")),
        "{created:?}"
    );

    let shown = service.checkpoint_show(&created.checkpoint.id)?;
    assert_eq!(shown.checkpoint.intent, "Add retry helper");
    assert_eq!(service.checkpoint_for_commit(&sha)?.len(), 1);
    assert_eq!(service.checkpoint_for_pr(17)?.len(), 1);
    #[cfg(feature = "code")]
    assert_eq!(service.checkpoint_for_symbol("retry_payment")?.len(), 1);
    #[cfg(not(feature = "code"))]
    {
        service.connection().execute(
            "INSERT INTO work_checkpoint_change(checkpoint_id,project,path,symbol_name,change_kind)
             VALUES(?,?,?,?,?)",
            rusqlite::params![
                created.checkpoint.id,
                service.project(),
                "src/retry.rs",
                "retry_payment",
                "added"
            ],
        )?;
        assert_eq!(service.checkpoint_for_symbol("retry_payment")?.len(), 1);
    }
    Ok(())
}

#[test]
fn review_gate_confirms_or_rejects_proposed_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let first = service.checkpoint_create(
        CheckpointCreate {
            intent: "Confirm this episode".into(),
            files: vec!["work.rs".into()],
            ..Default::default()
        },
        "local",
        10,
    )?;
    let confirmed = service.checkpoint_review(&first.checkpoint.id, true, "local", 11)?;
    assert_eq!(confirmed.checkpoint.review_status, "confirmed");
    assert!(
        confirmed
            .audit
            .iter()
            .any(|event| event.action == "confirmed")
    );

    let second = service.checkpoint_create(
        CheckpointCreate {
            intent: "Reject this episode".into(),
            files: vec!["work.rs".into()],
            ..Default::default()
        },
        "local",
        12,
    )?;
    let rejected = service.checkpoint_review(&second.checkpoint.id, false, "local", 13)?;
    assert_eq!(rejected.checkpoint.review_status, "rejected");
    Ok(())
}

#[test]
fn correlate_assigns_all_four_confidence_tiers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let project = dir.path().canonicalize()?;
    let project_str = project.to_str().unwrap();
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;

    let explicit_id = create_checkpoint(
        &service,
        Episode {
            intent: "Explicit trailer episode",
            session: "sess-explicit",
            file: "explicit.rs",
            cwd: Some(project_str),
            started: 1_700_010_000,
            ended: 1_700_010_060,
        },
    )?;
    let high_id = create_checkpoint(
        &service,
        Episode {
            intent: "High overlap episode",
            session: "sess-high",
            file: "high.rs",
            cwd: Some(project_str),
            started: 1_700_030_000,
            ended: 1_700_030_060,
        },
    )?;
    let medium_id = create_checkpoint(
        &service,
        Episode {
            intent: "Medium cwd episode",
            session: "sess-medium",
            file: "medium-session.rs",
            cwd: Some(project_str),
            started: 1_700_050_000,
            ended: 1_700_050_060,
        },
    )?;
    let low_id = create_checkpoint(
        &service,
        Episode {
            intent: "Low timestamp episode",
            session: "sess-low",
            file: "low-session.rs",
            cwd: Some("/tmp/other-worktree"),
            started: 1_700_070_000,
            ended: 1_700_070_060,
        },
    )?;

    let explicit_sha = commit_file(
        dir.path(),
        "explicit.rs",
        "fn explicit_marker() {}\n",
        &format!(
            "Explicit trailer\n\nMemora-Checkpoint: {explicit_id}\nHarness-Session: sess-explicit\n"
        ),
        1_700_010_030,
    );
    let high_sha = commit_file(
        dir.path(),
        "high.rs",
        "fn high_marker() {}\n",
        "High confidence change",
        1_700_030_030,
    );
    let medium_sha = commit_file(
        dir.path(),
        "medium-commit.rs",
        "fn medium_marker() {}\n",
        "Medium confidence change",
        1_700_050_030,
    );
    let low_sha = commit_file(
        dir.path(),
        "low-commit.rs",
        "fn low_marker() {}\n",
        "Low confidence change",
        1_700_070_030,
    );

    let report = service.checkpoint_correlate(None, 20, "local", 1_700_080_000)?;
    let find = |sha: &str, id: &str| {
        report
            .links
            .iter()
            .find(|link| link.commit_sha == sha && link.checkpoint_id == id)
            .cloned()
    };
    let explicit = find(&explicit_sha, &explicit_id).expect("explicit link");
    assert_eq!(explicit.confidence, "explicit");
    assert_eq!(explicit.review_status, "proposed");
    assert_eq!(explicit.trailer_key.as_deref(), Some("Memora-Checkpoint"));

    let high = find(&high_sha, &high_id).expect("high link");
    assert_eq!(high.confidence, "high");
    assert_eq!(high.review_status, "proposed");

    let medium = find(&medium_sha, &medium_id).expect("medium link");
    assert_eq!(medium.confidence, "medium");

    let low = find(&low_sha, &low_id).expect("low link");
    assert_eq!(low.confidence, "low");

    let shown = service.checkpoint_show(&explicit_id)?;
    assert!(
        shown
            .commits
            .iter()
            .any(|commit| commit.commit_sha == explicit_sha && commit.review_status == "proposed")
    );
    Ok(())
}

#[test]
fn correlate_reads_squash_merged_entire_and_harness_trailers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: "Harness session trailer".into(),
            sessions: vec!["harness-session-9".into()],
            files: vec!["work.rs".into()],
            ..Default::default()
        },
        "local",
        1_700_000_700,
    )?;
    let sha = commit_file(
        dir.path(),
        "squash.rs",
        "fn squash() {}\n",
        "Squash merge\n\n* earlier\n\nHarness-Session: harness-session-9\n",
        1_700_000_710,
    );
    let report = service.checkpoint_correlate(None, 10, "local", 1_700_000_720)?;
    assert!(report.links.iter().any(|link| {
        link.commit_sha == sha
            && link.checkpoint_id == view.checkpoint.id
            && link.confidence == "explicit"
            && link.trailer_key.as_deref() == Some("Harness-Session")
    }));
    Ok(())
}

#[test]
fn import_entire_remote_keeps_checkpoint_objects_outside_the_worktree() -> Result<()> {
    let sandbox = tempfile::tempdir()?;
    let origin = sandbox.path().join("bare.git");
    fs::create_dir(&origin)?;
    git(&origin, &["init", "--bare", "-q", "--initial-branch=main"]);
    let sender = sandbox.path().join("sender");
    fs::create_dir(&sender)?;
    init_repo(&sender);
    git(
        &sender,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    let checkpoint_id = "01REMOTEENTIRECHECKPOINT1";
    let head = commit_file(
        &sender,
        "linked.rs",
        "fn linked() {}\n",
        &format!("Linked work\n\nEntire-Checkpoint: {checkpoint_id}\n"),
        1_700_001_000,
    );
    git(&sender, &["push", "-q", "origin", "main"]);
    git(
        &sender,
        &["checkout", "-q", "--orphan", "entire/checkpoints/v1"],
    );
    git(&sender, &["rm", "-rf", "-q", "."]);
    fs::write(
        sender.join("metadata.json"),
        serde_json::to_vec(&serde_json::json!({
            "checkpoint_id": checkpoint_id,
            "summary": {"intent": "Document remote checkpoint import"},
            "files_touched": ["linked.rs"],
        }))?,
    )?;
    fs::write(sender.join("full.jsonl"), "{\"synthetic\":true}\n")?;
    git(&sender, &["add", "metadata.json", "full.jsonl"]);
    git(&sender, &["commit", "-qm", "checkpoint"]);
    let object = git_stdout(&sender, &["rev-parse", "HEAD"]);
    git(
        &sender,
        &[
            "push",
            "-q",
            "origin",
            "HEAD:refs/heads/entire/checkpoints/v1",
            "HEAD:refs/entire/checkpoints/01/modern",
        ],
    );

    let receiver = sandbox.path().join("receiver");
    git(
        sandbox.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            "--single-branch",
            "bare.git",
            "receiver",
        ],
    );
    git(&receiver, &["remote", "set-url", "origin", "../bare.git"]);
    let has_checkpoint_object = || {
        Command::new("git")
            .current_dir(&receiver)
            .args(["cat-file", "-e", &object])
            .output()
    };
    assert!(!has_checkpoint_object()?.status.success());
    let refs = git_stdout(&receiver, &["for-each-ref", "--format=%(refname)"]);
    let service = MemoraService::open(receiver.join("receiver.sqlite"), &receiver)?;
    assert!(
        service
            .checkpoint_import_entire("local", 1_700_001_010)?
            .imported
            .is_empty()
    );
    assert!(
        service
            .checkpoint_import_entire_remote("missing", "local", 1_700_001_010)
            .is_err()
    );
    let report = service.checkpoint_import_entire_remote("origin", "local", 1_700_001_010)?;
    assert_eq!(
        report.refs,
        [
            "entire/checkpoints/v1",
            "refs/entire/checkpoints/01/modern",
            "refs/heads/entire/checkpoints/v1",
        ]
    );
    assert_eq!(report.imported, [format!("entire_{checkpoint_id}")]);
    assert!(report.skipped_transcripts >= 1);
    let imported = service.checkpoint_show(&report.imported[0])?;
    assert_eq!(imported.checkpoint.review_status, "proposed");
    assert_eq!(
        imported.checkpoint.intent,
        "Document remote checkpoint import"
    );
    assert!(
        imported
            .commits
            .iter()
            .any(|commit| commit.commit_sha == head)
    );
    assert_eq!(
        git_stdout(&receiver, &["for-each-ref", "--format=%(refname)"]),
        refs
    );
    assert!(!has_checkpoint_object()?.status.success());
    let repeated = service.checkpoint_import_entire_remote("origin", "local", 1_700_001_020)?;
    assert!(repeated.imported.is_empty());
    Ok(())
}

#[test]
fn import_entire_is_read_only_and_links_trailers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let checkpoint_id = "01TESTCHECKPOINTID0001";
    git(
        dir.path(),
        &["checkout", "-q", "--orphan", "entire/checkpoints/v1"],
    );
    git(dir.path(), &["rm", "-rf", "-q", "."]);
    fs::write(
        dir.path().join("metadata.json"),
        format!(
            r#"{{
              "checkpoint_id": "{checkpoint_id}",
              "branch": "main",
              "files_touched": ["imported.rs"],
              "summary": {{"intent": "Imported retry work", "outcome": "done"}},
              "created_at": "2023-11-14T22:13:20Z"
            }}"#
        ),
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("0")).unwrap();
    fs::write(
        dir.path().join("0/metadata.json"),
        r#"{"session_id":"entire-session-1","agent":"codex","created_at":"2023-11-14T22:13:20Z"}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("0/prompt.txt"),
        "Import this prompt excerpt\n",
    )
    .unwrap();
    fs::write(dir.path().join("0/full.jsonl"), "{\"secret\":true}\n").unwrap();
    git(
        dir.path(),
        &[
            "add",
            "metadata.json",
            "0/metadata.json",
            "0/prompt.txt",
            "0/full.jsonl",
        ],
    );
    git_env(
        dir.path(),
        &["commit", "-q", "-m", "checkpoint"],
        &[
            ("GIT_AUTHOR_DATE", "1700000000 +0000"),
            ("GIT_COMMITTER_DATE", "1700000000 +0000"),
        ],
    );
    git(dir.path(), &["checkout", "-q", "main"]);
    let sha = commit_file(
        dir.path(),
        "imported.rs",
        "fn imported() {}\n",
        &format!("Import Entire work\n\nEntire-Checkpoint: {checkpoint_id}\n"),
        1_700_001_000,
    );
    let before = git_stdout(dir.path(), &["rev-parse", "entire/checkpoints/v1"]);
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let report = service.checkpoint_import_entire("local", 1_700_001_010)?;
    assert_eq!(report.imported.len(), 1);
    assert!(report.skipped_transcripts >= 1);
    let imported = service.checkpoint_show(&report.imported[0])?;
    assert_eq!(imported.checkpoint.source, "entire_import");
    assert_eq!(imported.checkpoint.review_status, "proposed");
    assert_eq!(imported.checkpoint.intent, "Imported retry work");
    assert!(
        imported
            .slices
            .iter()
            .any(|slice| slice.prompt_text.as_deref() == Some("Import this prompt excerpt"))
    );
    assert!(
        imported
            .changes
            .iter()
            .any(|change| change.path == "imported.rs")
    );
    assert!(
        imported
            .commits
            .iter()
            .any(|commit| commit.commit_sha == sha && commit.confidence == "explicit")
    );
    let after = git_stdout(dir.path(), &["rev-parse", "entire/checkpoints/v1"]);
    assert_eq!(before, after);
    let trailer = service.checkpoint_trailer(&imported.checkpoint.id)?;
    assert_eq!(
        trailer,
        format!("Memora-Checkpoint: {}", imported.checkpoint.id)
    );
    Ok(())
}

#[test]
fn native_slice_window_uses_commit_time_when_recorded_later() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let sha = commit_file(
        dir.path(),
        "later.rs",
        "fn later() {}\n",
        "Later record",
        1_700_100_000,
    );
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: "Record after the commit".into(),
            commits: vec![sha.clone()],
            files: vec!["later.rs".into()],
            ..Default::default()
        },
        "local",
        1_700_100_000 + 10_000,
    )?;
    assert_eq!(view.slices[0].started_at, Some(1_700_100_000));
    let report = service.checkpoint_correlate(None, 10, "local", 1_700_120_000)?;
    assert!(
        report
            .links
            .iter()
            .any(|link| { link.commit_sha == sha && link.checkpoint_id == view.checkpoint.id })
    );
    Ok(())
}

#[test]
fn create_collects_files_from_every_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let first = commit_file(dir.path(), "one.rs", "fn one() {}\n", "one", 1_700_200_000);
    let second = commit_file(dir.path(), "two.rs", "fn two() {}\n", "two", 1_700_200_100);
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: "Two commits".into(),
            commits: vec![first, second],
            files: vec!["manual.rs".into()],
            ..Default::default()
        },
        "local",
        1_700_200_200,
    )?;
    let paths: Vec<_> = view
        .changes
        .iter()
        .map(|change| change.path.as_str())
        .collect();
    assert!(paths.contains(&"manual.rs"), "{paths:?}");
    assert!(paths.contains(&"one.rs"), "{paths:?}");
    assert!(paths.contains(&"two.rs"), "{paths:?}");
    Ok(())
}

#[test]
fn root_commit_files_are_visible_to_correlation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let root = git_stdout(dir.path(), &["rev-list", "--max-parents=0", "HEAD"]);
    let project = dir.path().canonicalize()?;
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let id = create_checkpoint(
        &service,
        Episode {
            intent: "Root commit files",
            session: "sess-root",
            file: "work.rs",
            cwd: project.to_str(),
            started: 1_700_000_000,
            ended: 1_700_000_010,
        },
    )?;
    let report = service.checkpoint_correlate(None, 10, "local", 1_700_000_020)?;
    assert!(
        report.links.iter().any(|link| {
            link.commit_sha == root && link.checkpoint_id == id && link.confidence == "high"
        }),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn correlate_reuses_imported_session_checkpoints() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.connection().execute(
        "INSERT INTO memory(project,fingerprint,kind,content,state,observed_at) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            service.project(),
            "fp-session",
            "episodic",
            "edit src/session.rs",
            "pending",
            1_700_300_000
        ],
    )?;
    let memory_id = service.connection().last_insert_rowid();
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live) VALUES(?,?,?,?,?,?,?,1)",
        rusqlite::params![
            memory_id,
            "codex",
            dir.path().join("sess-imported.jsonl").to_string_lossy().as_ref(),
            "1",
            "user",
            "1700300000",
            "hash"
        ],
    )?;
    let sha = commit_file(
        dir.path(),
        "src/session.rs",
        "fn session() {}\n",
        "session change",
        1_700_300_010,
    );
    let first = service.checkpoint_correlate(None, 10, "local", 1_700_300_020)?;
    let second = service.checkpoint_correlate(None, 10, "local", 1_700_300_030)?;
    let ids: Vec<_> = first
        .links
        .iter()
        .filter(|link| link.commit_sha == sha)
        .map(|link| link.checkpoint_id.clone())
        .collect();
    assert_eq!(ids.len(), 1, "{first:?}");
    assert!(
        second
            .links
            .iter()
            .any(|link| link.checkpoint_id == ids[0] && link.commit_sha == sha)
    );
    assert_eq!(service.checkpoint_list(100)?.len(), 1);
    Ok(())
}

#[test]
fn harness_session_trailer_creates_checkpoint_for_imported_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    service.connection().execute(
        "INSERT INTO memory(project,fingerprint,kind,content,state,observed_at) VALUES(?,?,?,?,?,?)",
        rusqlite::params![
            service.project(),
            "fp-harness",
            "episodic",
            "harness prompt",
            "pending",
            1_700_400_000
        ],
    )?;
    let memory_id = service.connection().last_insert_rowid();
    service.connection().execute(
        "INSERT INTO evidence(memory_id,agent,path,position,role,event_time,hash,live) VALUES(?,?,?,?,?,?,?,1)",
        rusqlite::params![
            memory_id,
            "codex",
            dir.path().join("harness-unsaved.jsonl").to_string_lossy().as_ref(),
            "1",
            "user",
            "1797676080123",
            "hash"
        ],
    )?;
    let sha = commit_file(
        dir.path(),
        "harness.rs",
        "fn harness() {}\n",
        "Harness\n\nHarness-Session: harness-unsaved.jsonl\n",
        1_797_676_090,
    );
    let report = service.checkpoint_correlate(None, 10, "local", 1_797_676_100)?;
    assert!(
        report.links.iter().any(|link| {
            link.commit_sha == sha
                && link.confidence == "explicit"
                && link.trailer_key.as_deref() == Some("Harness-Session")
        }),
        "{report:?}"
    );
    Ok(())
}

#[test]
fn import_entire_supports_sharded_layout_refs_and_skips_bad_metadata() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let good = "01SHARDEDCHECKPOINT01";
    git(
        dir.path(),
        &["checkout", "-q", "--orphan", "entire/checkpoints/v1"],
    );
    git(dir.path(), &["rm", "-rf", "-q", "."]);
    let shard = format!("{}/{}", &good[..2], &good[2..]);
    fs::create_dir_all(dir.path().join(&shard).join("0")).unwrap();
    fs::write(
        dir.path().join(&shard).join("metadata.json"),
        format!(
            r#"{{"checkpoint_id":"{good}","files_touched":["sharded.rs"],"summary":{{"intent":"Sharded import"}},"created_at":"2023-11-14T22:13:20Z"}}"#
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join(&shard).join("0/metadata.json"),
        r#"{"session_id":"shard-session","agent":"codex"}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join(&shard).join("0/prompt.txt"),
        "shard prompt\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("zz/bad")).unwrap();
    fs::write(dir.path().join("zz/bad/metadata.json"), "{not-json").unwrap();
    git(dir.path(), &["add", "."]);
    git_env(
        dir.path(),
        &["commit", "-q", "-m", "sharded"],
        &[
            ("GIT_AUTHOR_DATE", "1700000000 +0000"),
            ("GIT_COMMITTER_DATE", "1700000000 +0000"),
        ],
    );
    let tree = git_stdout(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    git(
        dir.path(),
        &[
            "update-ref",
            "refs/entire/checkpoints/aa/refcheckpoint",
            &tree,
        ],
    );
    let service = MemoraService::open(dir.path().join("center.sqlite3"), dir.path())?;
    let report = service.checkpoint_import_entire("local", 1_700_500_000)?;
    assert!(
        report.imported.iter().any(|id| id.contains(good)),
        "{report:?}"
    );
    assert!(report.skipped >= 1, "{report:?}");
    let shown = service.checkpoint_show(&format!("entire_{good}"))?;
    assert_eq!(shown.checkpoint.intent, "Sharded import");
    assert!(!shown.slices.is_empty());
    Ok(())
}

#[test]
fn rerunning_correlate_and_import_keeps_confirmed_checkpoints() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let checkpoint_id = "01KEEPCONFIRMED000001";
    git(
        dir.path(),
        &["checkout", "-q", "--orphan", "entire/checkpoints/v1"],
    );
    git(dir.path(), &["rm", "-rf", "-q", "."]);
    fs::write(
        dir.path().join("metadata.json"),
        format!(
            r#"{{"checkpoint_id":"{checkpoint_id}","files_touched":["kept.rs"],"summary":{{"intent":"Keep import"}},"created_at":"2023-11-14T22:13:20Z"}}"#
        ),
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("0")).unwrap();
    fs::write(
        dir.path().join("0/metadata.json"),
        r#"{"session_id":"keep-session","agent":"codex"}"#,
    )
    .unwrap();
    fs::write(dir.path().join("0/prompt.txt"), "keep prompt\n").unwrap();
    git(dir.path(), &["add", "."]);
    git_env(
        dir.path(),
        &["commit", "-q", "-m", "checkpoint"],
        &[
            ("GIT_AUTHOR_DATE", "1700000000 +0000"),
            ("GIT_COMMITTER_DATE", "1700000000 +0000"),
        ],
    );
    git(dir.path(), &["checkout", "-q", "main"]);
    let db_dir = tempfile::tempdir()?;
    let project = dir.path().canonicalize()?;
    let service = MemoraService::open(db_dir.path().join("center.sqlite3"), dir.path())?;
    let id = create_checkpoint(
        &service,
        Episode {
            intent: "Confirm then recorrelate",
            session: "sess-keep",
            file: "keep.rs",
            cwd: project.to_str(),
            started: 1_700_600_000,
            ended: 1_700_600_060,
        },
    )?;
    let sha = commit_file(
        dir.path(),
        "keep.rs",
        "fn keep() {}\n",
        &format!("Keep\n\nMemora-Checkpoint: {id}\n"),
        1_700_600_030,
    );
    service.checkpoint_correlate(None, 10, "local", 1_700_600_040)?;
    service.checkpoint_review(&id, true, "local", 1_700_600_050)?;
    service.checkpoint_correlate(None, 10, "local", 1_700_600_060)?;
    let kept = service.checkpoint_show(&id)?;
    assert_eq!(kept.checkpoint.review_status, "confirmed");
    assert!(
        kept.commits
            .iter()
            .any(|commit| commit.commit_sha == sha && commit.review_status == "confirmed")
    );
    assert!(!kept.audit.iter().any(|event| event.action == "reopened"));

    commit_file(
        dir.path(),
        "kept.rs",
        "fn kept() {}\n",
        &format!("Keep import\n\nEntire-Checkpoint: {checkpoint_id}\n"),
        1_700_600_100,
    );
    let imported = service.checkpoint_import_entire("local", 1_700_600_110)?;
    let imported_id = imported.imported[0].clone();
    service.checkpoint_review(&imported_id, true, "local", 1_700_600_120)?;
    service.checkpoint_import_entire("local", 1_700_600_130)?;
    let imported_kept = service.checkpoint_show(&imported_id)?;
    assert_eq!(imported_kept.checkpoint.review_status, "confirmed");
    assert!(
        !imported_kept
            .audit
            .iter()
            .any(|event| event.action == "reopened")
    );
    Ok(())
}

#[test]
fn old_scan_checkpoint_table_still_opens() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    {
        let service = MemoraService::open(&db, dir.path())?;
        service.connection().execute(
            "INSERT INTO checkpoint(project,agent,path,digest,offset,workspace) VALUES(?,?,?,?,?,?)",
            rusqlite::params![service.project(), "codex", "session.jsonl", "abc", 12, Option::<String>::None],
        )?;
    }
    let service = MemoraService::open(&db, dir.path())?;
    let offset: i64 = service.connection().query_row(
        "SELECT offset FROM checkpoint WHERE path='session.jsonl'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(offset, 12);
    service.checkpoint_list(10)?;
    Ok(())
}
