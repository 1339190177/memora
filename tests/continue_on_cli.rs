use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn memora_bin() -> Option<PathBuf> {
    option_env!("CARGO_BIN_EXE_memora").map(PathBuf::from)
}

fn git_ok(dir: &Path, args: &[&str]) {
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
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "memora@example.com"]);
    git_ok(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("file.txt"), "seed\n").unwrap();
    git_ok(dir, &["add", "file.txt"]);
    git_ok(dir, &["commit", "-q", "-m", "seed"]);
}

#[test]
fn cli_continue_rejects_path_traversal_session_id() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    init_repo(&project);
    let victim = root.path().join("pr69-victim.jsonl");
    fs::write(&victim, "original\n").unwrap();
    let transcript = root.path().join("trav4.jsonl");
    fs::write(
        &transcript,
        concat!(
            "{\"schema\":\"memora.session/v1\",\"record\":\"session\",\"id\":\"../../../../pr69-victim\",\"provider\":\"universal\"}\n",
            "{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_1\",\"seq\":1,\"kind\":\"message\",\"role\":\"user\",\"text\":\"escape\"}\n",
        ),
    )
    .unwrap();
    let output = Command::new(&bin)
        .arg("--project")
        .arg(&project)
        .arg("--db")
        .arg(root.path().join("memora.db"))
        .args([
            "continue",
            "--from",
            transcript.to_str().unwrap(),
            "--on",
            "local",
        ])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "cli continue unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("session id"), "{stderr}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "original\n");
}
