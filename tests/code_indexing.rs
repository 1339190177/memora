//! Git/SQLite integration, including a deterministic cancellation between files.
#![cfg(feature = "code")]
use anyhow::{Result, ensure};
use memora::{Center, code::TrackedTree};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn a_cancelled_parallel_refresh_leaves_the_prior_snapshot_intact() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for i in 0..64 {
        fs::write(
            root.join(format!("file{i}.rs")),
            format!("fn old{i}() {{}}"),
        )?;
    }
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let initial = TrackedTree::read(db.project())?;
    assert_eq!(index.refresh()?.updated, 64);
    for i in 0..64 {
        fs::write(
            root.join(format!("file{i}.rs")),
            format!("fn version_two_{i}() {{}}"),
        )?;
    }
    let next = TrackedTree::read(db.project())?;
    assert!(initial != next);
    let aborted = index.refresh_tree(&next, |n, _| {
        ensure!(n < 5, "test interruption");
        Ok(())
    });
    assert!(aborted.is_err());
    assert_eq!(
        db.connection().query_row(
            "SELECT count(*) FROM code_symbol WHERE name LIKE 'old%'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        64
    );
    assert_eq!(index.refresh()?.updated, 64);
    assert_eq!(index.refresh()?.reused, 64);
    assert_eq!(
        index.search("version_two_49", 1, false, &[])?.hits[0]
            .location
            .path,
        "file49.rs"
    );
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn chunk_reuse_matches_the_model_input_and_survives_line_shifts() -> Result<()> {
    use memora::embedding::{DIM, MODEL};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("test.rs");
    let old =
        "// original\nfn keep() {}\nfn change() { run(); }\nfn wrong_model(){}\nfn malformed(){}\n";
    fs::write(&file, old)?;
    git(&root, &["add", "test.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.chunks, 4);
    let sql = db.connection();
    let mut sample = vec![0u8; DIM * 4];
    sample[..4].copy_from_slice(&1.0f32.to_le_bytes());
    sql.execute(
        "UPDATE code_chunk SET vector=?1,model=?2",
        rusqlite::params![sample, MODEL],
    )?;
    sql.execute(
        "UPDATE code_chunk SET model='other' WHERE body LIKE '%wrong_model%'",
        [],
    )?;
    sql.execute(
        "UPDATE code_chunk SET vector=X'01' WHERE body LIKE '%malformed%'",
        [],
    )?;
    fs::write(&file, format!("\n\n{}", old.replace("run();", "stop();")))?;
    let report = index.refresh()?;
    assert_eq!((report.updated, report.reused_vectors), (1, 1));
    assert_eq!(report.changed_paths, ["test.rs"]);
    assert_eq!(
        sql.query_row(
            "SELECT first_line,vector FROM code_chunk WHERE body LIKE '%keep%'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        )?,
        (4, sample)
    );
    assert_eq!(index.vector_queue(&[], &[])?.progress().chunk_vectors, 1);
    fs::write(&file, old.replace("original", "revised"))?;
    assert_eq!(index.refresh()?.reused_vectors, 0);
    sql.execute(
        "UPDATE code_chunk SET vector=zeroblob(4096),model=?",
        [MODEL],
    )?;
    git(&root, &["mv", "test.rs", "other.rs"]);
    let moved = index.refresh()?;
    assert_eq!(
        (moved.updated, moved.removed, moved.reused_vectors),
        (1, 1, 0)
    );
    assert_eq!(index.vector_queue(&[], &[])?.progress().chunk_vectors, 0);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn editing_inside_a_long_definition_keeps_its_other_passages() -> Result<()> {
    use memora::embedding::MODEL;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("large.rs");
    let body = (0..260)
        .map(|i| format!("    log_item({i:03});\n"))
        .collect::<String>();
    let source = format!("fn report() {{\n{body}}}\n");
    fs::write(&file, &source)?;
    git(&root, &["add", "large.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let first = index.refresh()?;
    assert_eq!(first.symbols, 1);
    assert!(first.chunks > 3);
    let seed = || {
        db.connection().execute(
            "UPDATE code_chunk SET vector=zeroblob(4096), model=?",
            [MODEL],
        )
    };
    seed()?;
    let edited = source.replace("log_item(130)", "log_item(999)");
    fs::write(&file, &edited)?;
    let changed = index.refresh()?;
    assert_eq!(changed.chunks, first.chunks);
    assert_eq!(changed.reused_vectors, first.chunks - 1);
    let mut queue = index.vector_queue(&changed.changed_paths, &[])?;
    let result = queue.step(8, |texts| {
        assert!(texts[0].contains("log_item(999)"));
        assert_eq!(
            texts
                .iter()
                .filter(|s| !s.contains("Responsibilities:"))
                .count(),
            1
        );
        anyhow::bail!("checked inputs")
    });
    assert_eq!(result.unwrap_err().to_string(), "checked inputs");
    seed()?;
    // The first line is context for all continuation passages.
    fs::write(
        &file,
        edited.replace("fn report()", "fn report(flag: bool)"),
    )?;
    assert_eq!(index.refresh()?.reused_vectors, 0);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn priority_queue_retries_without_sending_unrelated_or_sensitive_chunks() -> Result<()> {
    use memora::code::Priority;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for file in ["a.rs", "b.rs", "c.rs", "ghp_private.rs"] {
        fs::write(root.join(file), "fn start() {}\nfn finish() {}")?;
    }
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let mut queue = index.vector_queue(&["c.rs".into()], &["b.rs"])?;
    for _ in 0..2 {
        assert_eq!(queue.priority(), Some(Priority::Changed));
        let error = queue.step(8, |texts| {
            let paths = texts
                .iter()
                .map(|t| t.split_whitespace().next().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(paths, ["c.rs", "c.rs"]);
            anyhow::bail!("inference interrupted")
        });
        assert_eq!(error.unwrap_err().to_string(), "inference interrupted");
        let p = queue.progress();
        assert_eq!((p.chunk_vectors, p.module_vectors, p.skipped), (0, 0, 0));
    }
    let mut recent = index.vector_queue(&[], &["b.rs"])?;
    assert_eq!(recent.priority(), Some(Priority::Recent));
    let err = recent.step(8, |texts| {
        assert_eq!(texts.len(), 1);
        assert!(texts[0].starts_with("b.rs "));
        anyhow::bail!("recent")
    });
    assert_eq!(err.unwrap_err().to_string(), "recent");
    let mut overview = index.vector_queue(&[], &[])?;
    assert_eq!(overview.priority(), Some(Priority::Overview));
    let err = overview.step(8, |texts| {
        let paths = texts
            .iter()
            .map(|t| t.split_whitespace().next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["a.rs", "b.rs", "c.rs"]);
        anyhow::bail!("overview")
    });
    assert_eq!(err.unwrap_err().to_string(), "overview");
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn an_edit_during_inference_cannot_attach_a_vector_to_a_recycled_row_id() -> Result<()> {
    use memora::embedding::{self, DIM, MODEL};
    use std::time::Duration;

    fn encode(texts: &[&str]) -> Result<Vec<embedding::Unit>> {
        let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("{e}"))?;
        let port = server.server_addr().to_ip().unwrap().port();
        let data = (0..texts.len())
            .map(|i| serde_json::json!({"index": i, "embedding": vec![1; DIM]}))
            .collect::<Vec<_>>();
        let body = serde_json::json!({"model": MODEL, "data": data}).to_string();
        let responder = std::thread::spawn(move || -> Result<()> {
            let req = server.recv_timeout(Duration::from_secs(3))?.unwrap();
            req.respond(tiny_http::Response::from_string(body))?;
            Ok(())
        });
        let result = embedding::encode(&embedding::client(3), port, texts);
        responder.join().unwrap()?;
        result
    }

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let b = root.join("b.rs");
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    fs::write(&b, "fn old() {}\n")?;
    git(&root, &["add", "a.rs", "b.rs"]);
    let db = Center::open(root.join("db"), &root)?;
    let other = Center::open(root.join("db"), &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let mut queue = index.vector_queue(&[], &[])?;
    let id = || {
        db.connection().query_row(
            "SELECT id FROM code_chunk WHERE body!='fn first() {}'",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    let old_id = id()?;
    let result = queue.step(4, |texts| {
        assert_eq!(texts.len(), 2);
        assert!(texts[1].contains("fn old()"));
        // A second writer can finish before the network request returns.
        fs::write(&b, "fn replacement() {}\n")?;
        other.engine().code_index().refresh()?;
        assert_eq!(id()?, old_id);
        encode(texts)
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "code index changed during inference"
    );
    // The first row in the rejected batch must also roll back.
    let mut fresh = index.vector_queue(&[], &[])?;
    assert_eq!(fresh.progress().chunk_vectors, 0);
    while fresh.priority().is_some() {
        fresh.step(4, encode)?;
    }
    let progress = fresh.progress();
    assert_eq!((progress.chunk_vectors, progress.module_vectors), (2, 2));
    Ok(())
}
