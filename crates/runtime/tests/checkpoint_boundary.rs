use anyhow::Result;
use memora_runtime::{CheckpointCreate, CheckpointExport, MemoraService};
use std::fs;
use std::path::{Path, PathBuf};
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

fn open_service(dir: &Path) -> Result<MemoraService> {
    MemoraService::open(dir.join("center.sqlite3"), dir)
}

fn create_episode(
    service: &MemoraService,
    intent: &str,
    session: &str,
    file: &str,
    started: i64,
    ended: i64,
) -> Result<String> {
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: intent.into(),
            sessions: vec![session.into()],
            files: vec![file.into()],
            started_at: Some(started),
            ended_at: Some(ended),
            ..Default::default()
        },
        "local",
        ended,
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint_slice SET started_at=?, ended_at=?, cwd=? WHERE checkpoint_id=?",
        rusqlite::params![started, ended, service.project(), view.checkpoint.id],
    )?;
    service.connection().execute(
        "UPDATE work_checkpoint SET cwd=?, created_at=?, updated_at=?, branch=? WHERE id=?",
        rusqlite::params![
            service.project(),
            started,
            ended,
            "main",
            view.checkpoint.id
        ],
    )?;
    Ok(view.checkpoint.id)
}

#[test]
fn hook_install_status_uninstall_in_repo_and_worktree() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let db = dir.path().join("center.sqlite3");
    let hooks = PathBuf::from(git_stdout(
        dir.path(),
        &["rev-parse", "--git-path", "hooks"],
    ));
    let hooks = if hooks.is_absolute() {
        hooks
    } else {
        dir.path().join(hooks)
    };
    fs::create_dir_all(&hooks)?;
    fs::write(
        hooks.join("prepare-commit-msg"),
        "#!/bin/sh\necho keep-user-hook\n",
    )?;
    let installed = service.checkpoint_hook_install(Path::new("/usr/bin/true"), &db)?;
    assert!(installed.prepare_commit_msg.installed);
    assert!(installed.prepare_commit_msg.user_hook);
    assert!(installed.commit_msg.installed);
    assert!(installed.post_commit.installed);
    let commit_msg = fs::read_to_string(hooks.join("commit-msg"))?;
    assert!(commit_msg.contains("git rev-parse --show-toplevel"));
    assert!(!commit_msg.contains(&format!("--project '{}'", dir.path().display())));
    let status = service.checkpoint_hook_status()?;
    assert_eq!(status.hooks_path, installed.hooks_path);
    let body = fs::read_to_string(hooks.join("prepare-commit-msg"))?;
    assert!(body.contains("keep-user-hook"));
    assert!(body.contains("# >>> memora checkpoint hook >>>"));
    service.checkpoint_hook_uninstall()?;
    let restored = fs::read_to_string(hooks.join("prepare-commit-msg"))?;
    assert!(restored.contains("keep-user-hook"));
    assert!(!restored.contains("memora checkpoint hook"));

    let worktree = dir.path().join("wt");
    git(
        dir.path(),
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    let wt_service = MemoraService::open(worktree.join("center.sqlite3"), &worktree)?;
    let wt_status = wt_service
        .checkpoint_hook_install(Path::new("/usr/bin/true"), &worktree.join("center.sqlite3"))?;
    assert!(wt_status.prepare_commit_msg.installed);
    assert!(wt_status.hooks_path.contains("hooks"));
    wt_service.checkpoint_hook_uninstall()?;
    Ok(())
}

#[test]
fn hook_install_refuses_python_hook() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let hooks = dir.path().join(".git/hooks");
    fs::write(
        hooks.join("post-commit"),
        "#!/usr/bin/env python3\nprint(1)\n",
    )?;
    let err = service
        .checkpoint_hook_install(
            Path::new("/usr/bin/true"),
            &dir.path().join("center.sqlite3"),
        )
        .unwrap_err();
    assert!(err.to_string().contains("non-shell"), "{err}");
    Ok(())
}

#[test]
fn prepare_commit_msg_inserts_trailer_and_skips_duplicates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    create_episode(
        &service,
        "Add retry helper",
        "sess-live",
        "work.rs",
        1_700_000_100,
        1_700_000_200,
    )?;
    let message = dir.path().join("COMMIT_EDITMSG");
    fs::write(
        &message,
        "Add retry helper\n\n# Please enter the commit message\n",
    )?;
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_700_000_250)?;
    let updated = fs::read_to_string(&message)?;
    assert!(updated.contains("Harness-Session: sess-live"));
    assert!(
        updated.find("Harness-Session: sess-live").unwrap()
            < updated.find("# Please enter the commit message").unwrap()
    );
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_700_000_250)?;
    assert_eq!(
        fs::read_to_string(&message)?
            .matches("Harness-Session:")
            .count(),
        1
    );
    fs::write(&message, "Merge branch 'topic'\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("merge"), 1_700_000_250)?;
    assert_eq!(fs::read_to_string(&message)?, "Merge branch 'topic'\n");
    fs::write(&message, "Squash\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("squash"), 1_700_000_250)?;
    assert_eq!(fs::read_to_string(&message)?, "Squash\n");
    Ok(())
}

#[test]
fn merge_and_squash_commit_msg_skip_even_when_source_is_message() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    create_episode(
        &service,
        "Add retry helper",
        "sess-live",
        "work.rs",
        1_700_000_100,
        1_700_000_200,
    )?;
    git(dir.path(), &["checkout", "-q", "-b", "topic"]);
    fs::write(dir.path().join("topic.rs"), "fn topic() {}\n").unwrap();
    git(dir.path(), &["add", "topic.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "topic"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    fs::write(dir.path().join("main.rs"), "fn mainline() {}\n").unwrap();
    git(dir.path(), &["add", "main.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "mainline"]);
    git(dir.path(), &["merge", "--no-commit", "--no-ff", "topic"]);
    let message = dir.path().join("COMMIT_EDITMSG");
    fs::write(&message, "merge topic\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_700_000_250)?;
    service.checkpoint_commit_msg(&message, 1_700_000_250)?;
    assert_eq!(fs::read_to_string(&message)?, "merge topic\n");
    git(dir.path(), &["merge", "--abort"]);

    git(dir.path(), &["checkout", "-q", "-b", "squashsrc"]);
    fs::write(dir.path().join("squash.rs"), "fn squash() {}\n").unwrap();
    git(dir.path(), &["add", "squash.rs"]);
    git(dir.path(), &["commit", "-q", "-m", "squashsrc"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    git(dir.path(), &["merge", "--squash", "squashsrc"]);
    fs::write(&message, "squash topic\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_700_000_250)?;
    service.checkpoint_commit_msg(&message, 1_700_000_250)?;
    assert_eq!(fs::read_to_string(&message)?, "squash topic\n");
    Ok(())
}

#[test]
fn native_placeholder_session_is_not_injected_or_cross_linked() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    git(dir.path(), &["checkout", "-q", "-b", "topic"]);
    let topic = service.checkpoint_create(
        CheckpointCreate {
            intent: "Topic work without a session".into(),
            files: vec!["topic.rs".into()],
            started_at: Some(1_700_400_000),
            ended_at: Some(1_700_400_010),
            ..Default::default()
        },
        "local",
        1_700_400_010,
    )?;
    assert_eq!(topic.slices[0].session_id, "native");
    git(dir.path(), &["checkout", "-q", "main"]);
    let message = dir.path().join("COMMIT_EDITMSG");
    fs::write(&message, "Mainline commit\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_700_400_020)?;
    service.checkpoint_commit_msg(&message, 1_700_400_020)?;
    assert_eq!(fs::read_to_string(&message)?, "Mainline commit\n");
    let sha = commit_file(
        dir.path(),
        "main.rs",
        "fn mainline() {}\n",
        "Mainline commit\n\nHarness-Session: native\n",
        1_700_400_030,
    );
    let report = service.checkpoint_post_commit("hook", 1_700_400_040)?;
    assert!(
        report.links.iter().all(
            |link| link.trailer_key.as_deref() != Some("Harness-Session")
                || link.checkpoint_id != topic.checkpoint.id
        ),
        "{report:?}"
    );
    let shown = service.checkpoint_show(&topic.checkpoint.id)?;
    assert!(
        shown
            .commits
            .iter()
            .all(|commit| commit.trailer_key.as_deref() != Some("Harness-Session")),
        "{shown:?} {sha}"
    );
    Ok(())
}

#[test]
fn export_redacts_session_filesystem_paths() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let view = service.checkpoint_create(
        CheckpointCreate {
            intent: "Session path".into(),
            sessions: vec!["/home/alice/session.jsonl".into()],
            files: vec!["work.rs".into()],
            ..Default::default()
        },
        "local",
        1_700_500_000,
    )?;
    service.checkpoint_review(&view.checkpoint.id, true, "local", 1_700_500_010)?;
    let exported = service.checkpoint_export(
        CheckpointExport {
            include_proposed: true,
            limit: 20,
            format: "json".into(),
            ..Default::default()
        },
        1_700_500_020,
    )?;
    let packet = exported.packet.unwrap();
    let encoded = serde_json::to_string(&packet)?;
    assert!(!encoded.contains("/home/alice/session.jsonl"), "{encoded}");
    let markdown = service
        .checkpoint_export(
            CheckpointExport {
                include_proposed: true,
                limit: 20,
                format: "markdown".into(),
                ..Default::default()
            },
            1_700_500_030,
        )?
        .markdown
        .unwrap();
    assert!(
        !markdown.contains("/home/alice/session.jsonl"),
        "{markdown}"
    );
    Ok(())
}

#[test]
fn prepare_commit_msg_is_noop_without_recent_session() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let message = dir.path().join("COMMIT_EDITMSG");
    fs::write(&message, "No session\n")?;
    service.checkpoint_prepare_commit_msg(&message, Some("message"), 1_800_000_000)?;
    assert_eq!(fs::read_to_string(&message)?, "No session\n");
    Ok(())
}

#[test]
fn prepare_commit_msg_does_not_fill_an_empty_interactive_message() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    create_episode(
        &service,
        "Add retry helper",
        "sess-live",
        "work.rs",
        1_700_000_100,
        1_700_000_200,
    )?;
    let message = dir.path().join("COMMIT_EDITMSG");
    let empty = "\n# Please enter the commit message\n";
    fs::write(&message, empty)?;
    service.checkpoint_prepare_commit_msg(&message, None, 1_700_000_250)?;
    assert_eq!(fs::read_to_string(&message)?, empty);
    fs::write(&message, "Interactive retry\n")?;
    service.checkpoint_commit_msg(&message, 1_700_000_250)?;
    assert!(fs::read_to_string(&message)?.contains("Harness-Session: sess-live"));
    Ok(())
}

#[test]
fn hook_install_absolutizes_relative_db_path() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    service.checkpoint_hook_install(Path::new("/usr/bin/true"), Path::new("center.sqlite3"))?;
    let hooks = dir.path().join(".git/hooks");
    let body = fs::read_to_string(hooks.join("commit-msg"))?;
    let absolute = std::env::current_dir()?.join("center.sqlite3");
    assert!(
        body.contains(&absolute.display().to_string()),
        "{body}\n{}",
        absolute.display()
    );
    Ok(())
}

#[test]
fn post_commit_correlates_only_head() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let id = create_episode(
        &service,
        "Add retry helper",
        "sess-head",
        "retry.rs",
        1_700_100_000,
        1_700_100_100,
    )?;
    let first = commit_file(
        dir.path(),
        "retry.rs",
        "fn retry() {}\n",
        "Add retry helper\n\nHarness-Session: sess-head\n",
        1_700_100_120,
    );
    let report = service.checkpoint_post_commit("hook", 1_700_100_130)?;
    assert_eq!(report.scanned_commits, 1);
    assert!(
        report
            .links
            .iter()
            .any(|link| link.commit_sha == first && link.checkpoint_id == id),
        "{report:?}"
    );
    let second = commit_file(
        dir.path(),
        "later.rs",
        "fn later() {}\n",
        "Unrelated later work\n",
        1_700_200_000,
    );
    let again = service.checkpoint_post_commit("hook", 1_700_200_010)?;
    assert_eq!(again.scanned_commits, 1);
    assert!(again.links.iter().all(|link| link.commit_sha == second));
    let shown = service.checkpoint_show(&id)?;
    assert!(
        shown
            .commits
            .iter()
            .any(|commit| commit.commit_sha == first)
    );
    Ok(())
}

#[test]
fn export_defaults_to_confirmed_and_redacts_paths() -> Result<()> {
    let dir = tempfile::tempdir()?;
    init_repo(dir.path());
    let service = open_service(dir.path())?;
    let confirmed = create_episode(
        &service,
        "Confirmed retry",
        "sess-confirmed",
        "retry.rs",
        1_700_300_000,
        1_700_300_010,
    )?;
    let proposed = create_episode(
        &service,
        "Proposed leftover",
        "sess-proposed",
        "draft.rs",
        1_700_300_020,
        1_700_300_030,
    )?;
    let rejected = create_episode(
        &service,
        "Rejected noise",
        "sess-rejected",
        "noise.rs",
        1_700_300_040,
        1_700_300_050,
    )?;
    let sha = commit_file(
        dir.path(),
        "retry.rs",
        "fn retry() {}\n",
        "Confirmed retry\n",
        1_700_300_060,
    );
    service.checkpoint_record(
        &confirmed,
        CheckpointCreate {
            intent: "Confirmed retry".into(),
            sessions: vec!["sess-confirmed".into()],
            files: vec!["retry.rs".into()],
            commits: vec![sha.clone()],
            pull_requests: vec![17],
            validations: vec![format!(
                "test:passed:{}/scripts/run.sh",
                dir.path().display()
            )],
            started_at: Some(1_700_300_000),
            ended_at: Some(1_700_300_010),
            ..Default::default()
        },
        "local",
        1_700_300_070,
    )?;
    service.checkpoint_review(&confirmed, true, "local", 1_700_300_080)?;
    service.checkpoint_review(&rejected, false, "local", 1_700_300_090)?;

    let confirmed_only = service.checkpoint_export(
        CheckpointExport {
            limit: 20,
            format: "json".into(),
            ..Default::default()
        },
        1_700_300_100,
    )?;
    let packet = confirmed_only.packet.unwrap();
    assert_eq!(packet.schema_version, "memora.checkpoint.packet.v1");
    assert_eq!(packet.checkpoints.len(), 1);
    assert_eq!(packet.checkpoints[0].id, confirmed);
    let encoded = serde_json::to_string(&packet)?;
    assert!(!encoded.contains(&dir.path().display().to_string()));
    assert!(!encoded.contains("prompt_text"));
    assert_eq!(
        packet.checkpoints[0].validations[0].command.as_deref(),
        Some("redacted_local_path")
    );

    let with_proposed = service.checkpoint_export(
        CheckpointExport {
            include_proposed: true,
            limit: 20,
            format: "json".into(),
            ..Default::default()
        },
        1_700_300_110,
    )?;
    let ids: Vec<_> = with_proposed
        .packet
        .unwrap()
        .checkpoints
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert!(ids.contains(&confirmed));
    assert!(ids.contains(&proposed));
    assert!(!ids.contains(&rejected));

    let by_id = service.checkpoint_export(
        CheckpointExport {
            id: Some(confirmed.clone()),
            include_proposed: true,
            format: "json".into(),
            limit: 20,
            ..Default::default()
        },
        1_700_300_120,
    )?;
    assert_eq!(by_id.packet.unwrap().checkpoints[0].id, confirmed);

    let by_commit = service.checkpoint_export(
        CheckpointExport {
            commit: Some(sha.clone()),
            format: "json".into(),
            limit: 20,
            ..Default::default()
        },
        1_700_300_130,
    )?;
    assert_eq!(by_commit.packet.unwrap().checkpoints[0].id, confirmed);

    let by_pr = service.checkpoint_export(
        CheckpointExport {
            pr: Some("https://github.com/phodal/memora/pull/17".into()),
            format: "json".into(),
            limit: 20,
            ..Default::default()
        },
        1_700_300_140,
    )?;
    assert_eq!(by_pr.packet.unwrap().checkpoints[0].id, confirmed);

    let by_branch = service.checkpoint_export(
        CheckpointExport {
            branch: Some("main".into()),
            format: "markdown".into(),
            limit: 20,
            ..Default::default()
        },
        1_700_300_150,
    )?;
    let markdown = by_branch.markdown.unwrap();
    assert!(markdown.contains("Confirmed retry"));
    assert!(markdown.contains("`retry.rs`") || markdown.contains("retry.rs"));
    assert!(!markdown.contains(&dir.path().display().to_string()));
    Ok(())
}
