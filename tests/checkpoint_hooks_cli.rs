use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn memora_bin() -> Option<PathBuf> {
    option_env!("CARGO_BIN_EXE_memora").map(PathBuf::from)
}

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap()
}

fn git_ok(dir: &Path, args: &[&str]) {
    let output = git(dir, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) {
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "memora@example.com"]);
    git_ok(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("work.rs"), "fn work() {}\n").unwrap();
    git_ok(dir, &["add", "work.rs"]);
    git_ok(dir, &["commit", "-q", "-m", "seed"]);
}

fn run_memora(bin: &Path, dir: &Path, db: &Path, args: &[&str]) {
    let _ = run_memora_stdout(bin, dir, db, args);
}

fn run_memora_stdout(bin: &Path, dir: &Path, db: &Path, args: &[&str]) -> String {
    let output = Command::new(bin)
        .arg("--project")
        .arg(dir)
        .arg("--db")
        .arg(db)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "memora {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn write_editor(path: &Path, body: &str) {
    fs::write(
        path,
        format!("#!/bin/sh\ncat > \"$1\" <<'EOF'\n{body}\nEOF\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }
}

#[test]
fn git_commit_hooks_preserve_empty_cancel_and_insert_trailers() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    run_memora(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "create",
            "Add retry helper",
            "--session",
            "sess-cli",
            "--file",
            "work.rs",
        ],
    );
    run_memora(&bin, dir.path(), &db, &["checkpoint", "hook", "install"]);

    fs::write(dir.path().join("empty.rs"), "fn empty() {}\n").unwrap();
    git_ok(dir.path(), &["add", "empty.rs"]);
    let empty = Command::new("git")
        .args(["commit"])
        .current_dir(dir.path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    assert!(!empty.status.success());
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(
        stderr.contains("empty commit message") || stderr.contains("Aborting commit"),
        "{stderr}"
    );

    let editor = dir.path().join("editor.sh");
    write_editor(&editor, "Interactive retry");
    fs::write(dir.path().join("interactive.rs"), "fn interactive() {}\n").unwrap();
    git_ok(dir.path(), &["add", "interactive.rs"]);
    let interactive = Command::new("git")
        .args(["commit"])
        .current_dir(dir.path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", editor.to_str().unwrap())
        .output()
        .unwrap();
    assert!(
        interactive.status.success(),
        "{}",
        String::from_utf8_lossy(&interactive.stderr)
    );
    let interactive_msg =
        String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(
        interactive_msg.contains("Harness-Session:"),
        "{interactive_msg}"
    );

    fs::write(dir.path().join("flag.rs"), "fn flag() {}\n").unwrap();
    git_ok(dir.path(), &["add", "flag.rs"]);
    git_ok(dir.path(), &["commit", "-q", "-m", "feat: x"]);
    let flag_msg =
        String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(flag_msg.contains("Harness-Session:"), "{flag_msg}");

    let verbose_editor = dir.path().join("verbose-editor.sh");
    write_editor(&verbose_editor, "Verbose retry");
    fs::write(dir.path().join("verbose.rs"), "fn verbose() {}\n").unwrap();
    git_ok(dir.path(), &["add", "verbose.rs"]);
    let verbose = Command::new("git")
        .args(["commit", "-v"])
        .current_dir(dir.path())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", verbose_editor.to_str().unwrap())
        .output()
        .unwrap();
    assert!(
        verbose.status.success(),
        "{}",
        String::from_utf8_lossy(&verbose.stderr)
    );
    let verbose_msg =
        String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(verbose_msg.contains("Harness-Session:"), "{verbose_msg}");
    assert!(!verbose_msg.contains("diff --git"), "{verbose_msg}");
}

#[test]
fn linked_worktree_commit_correlates_that_worktree_head() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    run_memora(&bin, dir.path(), &db, &["checkpoint", "hook", "install"]);

    let worktree = dir.path().join("wt");
    git_ok(
        dir.path(),
        &["worktree", "add", "-q", worktree.to_str().unwrap()],
    );
    run_memora(
        &bin,
        &worktree,
        &db,
        &[
            "checkpoint",
            "create",
            "Worktree retry",
            "--session",
            "sess-wt",
            "--file",
            "work.rs",
        ],
    );
    fs::write(worktree.join("wt.rs"), "fn wt() {}\n").unwrap();
    git_ok(&worktree, &["add", "wt.rs"]);
    git_ok(
        &worktree,
        &[
            "commit",
            "-q",
            "-m",
            "Worktree retry\n\nHarness-Session: sess-wt",
        ],
    );
    let head = String::from_utf8(git(&worktree, &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_string();
    let main_head = String::from_utf8(git(dir.path(), &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_string();
    assert_ne!(head, main_head);
    let output = Command::new(&bin)
        .args([
            "--project",
            worktree.to_str().unwrap(),
            "--db",
            db.to_str().unwrap(),
            "checkpoint",
            "for-commit",
            &head,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = String::from_utf8(output.stdout).unwrap();
    assert!(body.contains(&head), "{body}");
}

#[test]
fn merge_and_squash_dash_m_do_not_insert_harness_session() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    run_memora(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "create",
            "Add retry helper",
            "--session",
            "sess-cli",
            "--file",
            "work.rs",
        ],
    );
    run_memora(&bin, dir.path(), &db, &["checkpoint", "hook", "install"]);

    git_ok(dir.path(), &["checkout", "-q", "-b", "topic"]);
    fs::write(dir.path().join("topic.rs"), "fn topic() {}\n").unwrap();
    git_ok(dir.path(), &["add", "topic.rs"]);
    git_ok(dir.path(), &["commit", "-q", "-m", "topic work"]);
    git_ok(dir.path(), &["checkout", "-q", "main"]);
    fs::write(dir.path().join("main.rs"), "fn mainline() {}\n").unwrap();
    git_ok(dir.path(), &["add", "main.rs"]);
    git_ok(dir.path(), &["commit", "-q", "-m", "mainline work"]);
    git_ok(dir.path(), &["merge", "--no-commit", "--no-ff", "topic"]);
    git_ok(dir.path(), &["commit", "-m", "merge topic"]);
    let merge_msg =
        String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(!merge_msg.contains("Harness-Session:"), "{merge_msg}");

    git_ok(dir.path(), &["checkout", "-q", "-b", "squashsrc"]);
    fs::write(dir.path().join("squash.rs"), "fn squash() {}\n").unwrap();
    git_ok(dir.path(), &["add", "squash.rs"]);
    git_ok(dir.path(), &["commit", "-q", "-m", "squash source"]);
    git_ok(dir.path(), &["checkout", "-q", "main"]);
    git_ok(dir.path(), &["merge", "--squash", "squashsrc"]);
    git_ok(dir.path(), &["commit", "-m", "squash topic"]);
    let squash_msg =
        String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(!squash_msg.contains("Harness-Session:"), "{squash_msg}");
}

#[test]
fn checkpoint_without_session_does_not_emit_native_trailer() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    git_ok(dir.path(), &["checkout", "-q", "-b", "topic"]);
    run_memora(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "create",
            "Topic work without a session",
            "--file",
            "work.rs",
        ],
    );
    run_memora(&bin, dir.path(), &db, &["checkpoint", "hook", "install"]);
    git_ok(dir.path(), &["checkout", "-q", "main"]);
    fs::write(dir.path().join("main.rs"), "fn mainline() {}\n").unwrap();
    git_ok(dir.path(), &["add", "main.rs"]);
    git_ok(dir.path(), &["commit", "-q", "-m", "mainline commit"]);
    let message = String::from_utf8(git(dir.path(), &["log", "-1", "--format=%B"]).stdout).unwrap();
    assert!(!message.contains("Harness-Session: native"), "{message}");
    assert!(!message.contains("Harness-Session:"), "{message}");
}

#[test]
fn cli_export_redacts_single_segment_and_home_paths() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let db = dir.path().join("center.sqlite3");
    let created = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "create",
            "See https://github.com/phodal/memora and src/main.rs",
            "--session",
            "sess-export",
            "--file",
            "src/main.rs",
            "--validation",
            "test:passed:cat /secret.env",
            "--pr",
            "63",
        ],
    );
    let id = created
        .split("\"id\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_string();
    run_memora(
        &bin,
        dir.path(),
        &db,
        &["checkpoint", "review", &id, "--approve"],
    );
    let json = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &["checkpoint", "export", "--id", &id],
    );
    let markdown = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &["checkpoint", "export", "--id", &id, "--format", "markdown"],
    );
    assert!(!json.contains("/secret.env"), "{json}");
    assert!(!markdown.contains("/secret.env"), "{markdown}");
    assert!(json.contains("redacted_local_path"), "{json}");
    assert!(markdown.contains("redacted_local_path"), "{markdown}");
    assert!(json.contains("https://github.com/phodal/memora"), "{json}");
    assert!(json.contains("src/main.rs"), "{json}");
    assert!(
        markdown.contains("https://github.com/phodal/memora"),
        "{markdown}"
    );
    assert!(markdown.contains("src/main.rs"), "{markdown}");

    let home = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "create",
            "Home path command",
            "--session",
            "sess-home",
            "--file",
            "src/main.rs",
            "--validation",
            "test:passed:python ~/check.py",
        ],
    );
    let home_id = home
        .split("\"id\": \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_string();
    run_memora(
        &bin,
        dir.path(),
        &db,
        &["checkpoint", "review", &home_id, "--approve"],
    );
    let home_json = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &["checkpoint", "export", "--id", &home_id],
    );
    let home_markdown = run_memora_stdout(
        &bin,
        dir.path(),
        &db,
        &[
            "checkpoint",
            "export",
            "--id",
            &home_id,
            "--format",
            "markdown",
        ],
    );
    assert!(!home_json.contains("~/check.py"), "{home_json}");
    assert!(!home_markdown.contains("~/check.py"), "{home_markdown}");
    assert!(home_json.contains("redacted_local_path"), "{home_json}");
    assert!(
        home_markdown.contains("redacted_local_path"),
        "{home_markdown}"
    );
}
