#![cfg(feature = "cli")]

use anyhow::Result;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn fixture(root: &Path) -> Result<()> {
    let git = |args: &[&str]| -> Result<()> {
        let result = Command::new("git").current_dir(root).args(args).output()?;
        assert!(result.status.success(), "{result:?}");
        Ok(())
    };
    git(&["init", "-q"])?;
    fs::write(
        root.join("lib.rs"),
        "fn target() {}\nfn caller() { target(); }\n",
    )?;
    git(&["add", "lib.rs"])?;
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "fixture",
    ])
}

fn graph(root: &Path, args: &[&str], destination: Option<&Path>) -> Result<Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memora"));
    command
        .current_dir(root)
        .args(["--db", ":memory:", "code"])
        .args(args);
    if let Some(path) = destination {
        command.arg("--output").arg(path);
    }
    Ok(command.output()?)
}

#[test]
fn graph_outputs_write_stdout_bytes_to_a_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root)?;
    let artifact = Path::new("saved.graph");
    for args in [
        &["snapshot", "--format", "ndjson"][..],
        &["snapshot", "--head", "HEAD", "--format", "ndjson"][..],
        &["snapshot", "--head", "HEAD", "--format", "compact-ndjson"],
        &["snapshot", "--head", "HEAD", "--format", "scip"],
        &["symbols", "--head", "HEAD", "--file", "lib.rs"],
        &["edges", "--head", "HEAD", "--relation", "CALLS"],
    ] {
        let stdout = graph(root, args, None)?;
        assert!(stdout.status.success(), "{args:?} {stdout:?}");
        assert!(!stdout.stdout.is_empty(), "{args:?}");
        fs::write(root.join(artifact), "previous export")?;
        let saved = graph(root, args, Some(artifact))?;
        assert!(saved.status.success(), "{args:?} {saved:?}");
        assert!(saved.stdout.is_empty(), "{args:?}");
        assert_eq!(saved.stderr, stdout.stderr, "{args:?}");
        assert_eq!(fs::read(root.join(artifact))?, stdout.stdout, "{args:?}");
        if args.last() == Some(&"scip") {
            serde_json::from_slice::<serde_json::Value>(&saved.stderr)?;
        }
    }
    Ok(())
}

#[test]
fn a_failed_export_preserves_the_destination() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root)?;
    let artifact = root.join("saved.graph");
    fs::write(&artifact, b"previous export")?;
    let failed = graph(
        root,
        &["snapshot", "--head", "invalid-ref"],
        Some(&artifact),
    )?;
    assert!(!failed.status.success(), "{failed:?}");
    assert!(failed.stdout.is_empty());
    assert_eq!(fs::read(&artifact)?, b"previous export");
    assert!(!fs::read_dir(root)?.any(|entry| {
        entry.is_ok_and(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".memora-export-")
        })
    }));

    let absent_parent = root.join("missing/saved.graph");
    let failed = graph(root, &["snapshot", "--head", "HEAD"], Some(&absent_parent))?;
    assert!(!failed.status.success(), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("--output"));
    assert!(!absent_parent.exists());

    #[cfg(unix)]
    {
        let link = root.join("link.graph");
        std::os::unix::fs::symlink(&artifact, &link)?;
        let failed = graph(root, &["snapshot", "--head", "HEAD"], Some(&link))?;
        assert!(!failed.status.success(), "{failed:?}");
        assert!(String::from_utf8_lossy(&failed.stderr).contains("symbolic link"));
        assert!(fs::symlink_metadata(link)?.is_symlink());
        assert_eq!(fs::read(&artifact)?, b"previous export");
    }
    Ok(())
}
