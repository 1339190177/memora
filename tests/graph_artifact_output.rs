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

#[test]
fn evidence_graph_exports_and_queries_are_interoperable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root)?;
    fs::write(
        root.join("guide.md"),
        "# Workflow\n\n1. Run `caller()`.\n2. Check `target()`.\n",
    )?;
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(["add", "guide.md"])
            .status()?
            .success()
    );
    let run = |args: &[&str]| -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_memora"))
            .current_dir(root)
            .args(["--db", "state.db", "--home", "home", "graph"])
            .args(args)
            .output()?)
    };
    let call = |args: &[&str]| -> Result<serde_json::Value> {
        let output = run(args)?;
        assert!(output.status.success(), "{args:?} {output:?}");
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let report = call(&["build", "--output", "native.json"])?;
    let snapshot = call(&["export"])?;
    assert_eq!(
        snapshot,
        serde_json::from_slice::<serde_json::Value>(&fs::read(root.join("native.json"))?)?
    );
    assert_eq!(report["nodes"], snapshot["nodes"].as_array().unwrap().len());
    assert_eq!(report["hyperedges"], 1);
    assert_eq!(call(&["build"])?["coverage"]["markdown_reused"], 1);
    let compatible = call(&["export", "--format", "graphify"])?;
    call(&["build", "--format", "graphify", "--output", "graph.json"])?;
    assert_eq!(
        compatible,
        serde_json::from_slice::<serde_json::Value>(&fs::read(root.join("graph.json"))?)?
    );
    assert_eq!(compatible["graph"]["hyperedges"], compatible["hyperedges"]);
    assert_eq!(
        compatible["hyperedges"][0]["nodes"],
        snapshot["hyperedges"][0]["members"]
    );
    for (native, other) in snapshot["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .zip(compatible["nodes"].as_array().unwrap())
    {
        assert_eq!(native["id"], other["id"]);
        assert!(other["file_type"].is_string() && other["community"].is_number());
    }
    let links = compatible["links"].as_array().unwrap();
    assert_eq!(report["edges"], links.len());
    for (index, link) in links.iter().enumerate() {
        assert_eq!(link["key"], index);
        assert_eq!(link["source"], snapshot["links"][index]["source"]);
        assert_eq!(link["target"], snapshot["links"][index]["target"]);
        assert_eq!(
            link["confidence_score"],
            snapshot["links"][index]["confidence"]
        );
        assert!(matches!(
            link["confidence"].as_str(),
            Some("EXTRACTED" | "INFERRED" | "AMBIGUOUS")
        ));
    }
    assert!(
        links
            .iter()
            .any(|e| e["relation"] == "calls" && e["source_location"] == "L2")
    );
    let path = call(&["path", "Workflow", "caller", "--weighted"])?;
    assert_eq!(path["hops"], 2);
    assert_eq!(path["edges"][1]["source_file"], "guide.md");
    assert_eq!(call(&["path", "target", "Workflow"])?["found"], false);
    assert_eq!(
        call(&["path", "target", "Workflow", "--undirected"])?["found"],
        true
    );
    assert_eq!(call(&["chain", "caller", "target"])?["hops"], 1);
    assert_eq!(
        call(&["query", "--seed", "Workflow", "--dfs"])?["strategy"],
        "dfs"
    );
    assert!(
        !run(&[
            "path",
            "Workflow",
            "target",
            "--direction",
            "in",
            "--undirected"
        ])?
        .status
        .success()
    );
    assert!(!run(&["build", "--scope", "docs"])?.status.success());
    assert!(!run(&["build", "--format", "graphify"])?.status.success());
    assert!(!run(&["chain", "Workflow", "caller"])?.status.success());
    #[cfg(unix)]
    {
        let link = root.join("unsafe.json");
        std::os::unix::fs::symlink(root.join("guide.md"), link)?;
        assert!(
            !run(&["export", "--output", "unsafe.json"])?
                .status
                .success()
        );
        assert!(fs::read_to_string(root.join("guide.md"))?.starts_with("# Workflow"));
    }
    Ok(())
}

#[test]
fn offline_view_keeps_untrusted_evidence_as_data_and_source_is_opt_in() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fixture(root)?;
    let comment = "</script><script>untrusted()</script><!--DATA-->";
    fs::write(
        root.join("lib.rs"),
        format!("fn target() {{}} // Out of scope\nfn caller() {{ target(); }} // {comment}\n"),
    )?;
    let run = |args: &[&str]| -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_memora"))
            .current_dir(root)
            .args([
                "--db", "state.db", "--home", "home", "graph", "chain", "caller", "target",
            ])
            .args(args)
            .output()?)
    };
    assert!(!run(&["--with-source"])?.status.success());
    for source in [false, true] {
        let mut args = vec!["--html", "path.html"];
        if source {
            args.push("--with-source");
        }
        let result = run(&args)?;
        assert!(result.status.success(), "{result:?}");
        let stdout: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        let html = fs::read_to_string(root.join("path.html"))?;
        assert!(html.contains("default-src 'none'"));
        assert_eq!(html.matches("</script>").count(), 2);
        assert!(!html.contains("Out of scope"));
        assert!(!html.contains(comment));
        let (_, body) = html
            .split_once("<script id=\"payload\" type=\"application/json\">")
            .unwrap();
        let (payload, _) = body.split_once("</script>").unwrap();
        let data: serde_json::Value = serde_json::from_str(payload)?;
        assert_eq!(data["report"], stdout);
        assert_eq!(stdout["calls_only"], true);
        assert_eq!(stdout["hops"], 1);
        if source {
            assert!(
                data["lines"]["lib.rs"]["2"]
                    .as_str()
                    .unwrap()
                    .ends_with(comment)
            );
        } else {
            assert!(data["lines"].is_null());
            assert!(!html.contains("untrusted()"));
        }
    }
    Ok(())
}
