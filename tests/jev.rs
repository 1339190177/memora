//! The hosted CLI must be safe to test with no network and no real key.
#![cfg(feature = "jev")]
use std::{fs, process::Command};

#[test]
fn exact_and_sensitive_queries_do_not_need_a_key() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    fs::write(
        root.join("demo.rs"),
        "fn read_state() {}\nfn save_state() {}\n",
    )
    .unwrap();
    git(&["add", "demo.rs"]);
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_memora"))
            .current_dir(&root)
            .env_remove("TYPESAFE_API_KEY")
            .arg("--home")
            .arg(&root)
            .arg("--db")
            .arg(root.join("test.sqlite"))
            .arg("--project")
            .arg(&root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(cli(&["code-index"]).status.success());
    for (q, status) in [
        ("read_state", "exact"),
        ("apikey_example read_state", "sensitive"),
    ] {
        let out = cli(&["code", q, "--rerank=jev", "--limit", "1"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(data["rerank"]["status"], status);
        assert_eq!(data["rerank"]["calls"], 0);
        assert!(data["hits"].as_array().unwrap().len() <= 1);
    }
    let out = cli(&["code", "state", "--rerank=jev", "--history"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("code-only"));
    let out = cli(&["code", "state", "--rerank=jev"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("TYPESAFE_API_KEY"));
}
