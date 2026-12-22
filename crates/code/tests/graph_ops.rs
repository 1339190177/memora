use anyhow::Result;
use memora_code::{CodeIndex, GitRepo, RevisionPathRules};
use rusqlite::Connection;
use std::{fs, path::Path, process::Command, time::Instant};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn project(files: &[(&str, &str)]) -> Result<(tempfile::TempDir, Connection)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    for (name, src) in files {
        fs::create_dir_all(root.join(name).parent().unwrap())?;
        fs::write(root.join(name), src)?;
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    Ok((tmp, Connection::open_in_memory()?))
}

#[test]
fn git_reader_commit_diff_blob_and_history() -> Result<()> {
    let (tmp, _) = project(&[("lib.rs", "fn alpha() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "fn alpha() {\n    2;\n}\nfn beta() {}\n",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit"]);
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let head = repo.commit("HEAD")?;
    assert_eq!(head.subject, "edit");
    assert_eq!(head.parents.len(), 1);
    let changed = repo.changed_files(&head.parents[0], &head.id)?;
    assert!(changed.iter().any(|f| f.path == "lib.rs"));
    let blob = repo.blob("HEAD", "lib.rs")?.unwrap();
    assert!(blob.contains("fn beta"));
    assert!(!repo.history("HEAD", 8)?.is_empty());
    Ok(())
}

#[test]
fn filtered_exports_preserve_snapshot_records_and_order() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    let (tmp, db) = project(&[
        (
            "src.py",
            "def beta(): return 1\ndef alpha(): return 2\ndef entry(): return beta() + alpha() + beta() + missing()\ndef also(): return alpha()\n",
        ),
        ("other.py", "def other(): pass\n"),
        (
            "lib.rs",
            "fn compute() -> i32 { 1 }\nfn consume() -> i32 { compute() }\n",
        ),
        (".graphignore", "ignored.py\n"),
        ("ignored.py", "def hidden(): pass\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let expected = |snapshot: &str, keep: &dyn Fn(&serde_json::Value) -> bool| -> String {
        snapshot
            .lines()
            .filter_map(|line| {
                let record = serde_json::from_str(line).expect("snapshot record");
                keep(&record).then(|| format!("{line}\n"))
            })
            .collect()
    };
    let from_id = "compound-v1:src.py:function:entry";
    let to_id = "compound-v1:src.py:function:alpha";
    let worktree = index.snapshot_ndjson()?;
    let committed = index.snapshot_revision_ndjson("HEAD")?;
    assert_eq!(
        index.symbols_ndjson(Some("src.py"))?,
        expected(&worktree, &|row| {
            row["record_type"] == "symbol" && row["path"] == "src.py"
        })
    );
    assert_eq!(
        index
            .edges_ndjson(Some(from_id), None, Some("CALLS"))?
            .lines()
            .count(),
        3
    );
    for (from, to) in [
        (Some(from_id), None),
        (None, Some(to_id)),
        (Some(from_id), Some(to_id)),
        (Some("compound-v1:src.py:function:absent"), None),
    ] {
        let matches = |row: &serde_json::Value| {
            row["type"] == "CALLS"
                && from.is_none_or(|id| row["from_id"] == id)
                && to.is_none_or(|id| row["to_id"] == id)
        };
        assert_eq!(
            index.edges_ndjson(from, to, Some("CALLS"))?,
            expected(&worktree, &matches)
        );
        assert_eq!(
            index.edges_revision_ndjson("HEAD", from, to, Some("CALLS"))?,
            expected(&committed, &matches)
        );
    }
    for profile in [Full, Fast, SyntaxOnly] {
        let snapshot = index.snapshot_revision_ndjson_profile("HEAD", profile)?;
        let selected = expected(&snapshot, &|row| {
            row["record_type"] == "symbol" && row["path"] == "src.py"
        });
        assert!(!selected.is_empty() && selected.contains("body_hash"));
        assert_eq!(
            index.symbols_revision_ndjson_profile("HEAD", Some("src.py"), profile)?,
            selected
        );
        assert!(
            index
                .symbols_revision_ndjson_profile("HEAD", Some("ignored.py"), profile)?
                .is_empty()
        );
    }
    let consumer = "compound-v1:lib.rs:function:consume";
    let matches = |row: &serde_json::Value| row["type"] == "DATA_FLOWS" && row["to_id"] == consumer;
    let flow = expected(&committed, &matches);
    assert!(flow.contains("evidence"), "{flow}");
    assert_eq!(
        index.edges_revision_ndjson("HEAD", None, Some(consumer), Some("DATA_FLOWS"))?,
        flow
    );
    Ok(())
}

#[test]
fn stable_ids_survive_line_shifts_and_body_edits() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn greet() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let before = index.def("greet", None)?;
    fs::write(root.join("lib.rs"), "\n\nfn greet() {\n    2;\n}\n")?;
    index.refresh()?;
    let after = index.def("greet", None)?;
    assert_eq!(before.definitions[0].id, after.definitions[0].id);
    assert_ne!(before.definitions[0].start, after.definitions[0].start);
    Ok(())
}

#[test]
fn call_hops_preserve_the_intermediate_endpoint_in_both_views() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "fn leaf() {}\nfn middle() { leaf(); }\nfn entry() { middle(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    for (name, direction, last, line) in [("leaf", "in", "entry", 3), ("entry", "out", "leaf", 2)] {
        for result in [
            index.graph_neighbors(name, None, "CALLS", direction, 2)?,
            index.graph_neighbors_revision("HEAD", name, None, "CALLS", direction, 2)?,
        ] {
            let edges = result.neighbors;
            assert_eq!(edges.len(), 2);
            assert_eq!(edges[0].symbol.name, "middle");
            assert_eq!(edges[0].depth, 1);
            assert!(edges[0].via_id.is_none());
            assert_eq!(edges[1].symbol.name, last);
            assert_eq!(edges[1].depth, 2);
            assert_eq!(edges[1].via_id.as_ref(), Some(&edges[0].symbol.id));
            assert_eq!(edges[1].line, line);
        }
    }
    Ok(())
}

#[test]
fn def_neighbors_impact_and_snapshot_use_the_resolved_graph() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "lib.rs",
            "fn callee() {\n    1;\n}\nfn caller() {\n    callee();\n}\n#[test]\nfn test_caller() {\n    caller();\n}\n",
        ),
        ("other.rs", "fn unrelated() {\n    1;\n}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let def = index.def("callee", None)?;
    assert_eq!(def.definitions.len(), 1);
    let explained = index.explain("callee", None)?;
    assert!(explained.callers.iter().any(|n| n.symbol.name == "caller"));
    let neighbors = index.graph_neighbors("callee", None, "CALLS", "in", 2)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|n| n.symbol.name == "caller")
    );
    let impact = index.impact("callee", None, 2)?;
    assert!(impact.dependents_count >= 1);
    assert_eq!(impact.dependents_evidence, "graph");
    assert!(
        impact.tests.iter().any(|t| t.name == "test_caller")
            || impact
                .callers
                .iter()
                .any(|n| n.symbol.is_test || n.symbol.name == "caller")
    );
    let symbols = index.symbols_ndjson(None)?;
    assert!(
        symbols.contains("\"record_type\":\"symbol\"") || symbols.contains("\"name\":\"callee\"")
    );
    let edges = index.edges_ndjson(None, None, Some("CALLS"))?;
    assert!(edges.contains("\"type\":\"CALLS\"") || edges.contains("\"type\": \"CALLS\""));
    let health = index.health()?;
    assert_eq!(health.status, "ok");
    assert!(health.symbols >= 1);
    assert_eq!(health.source_files, health.indexed_files);
    assert_eq!(health.unindexed_files, 0);
    assert_eq!(health.flagged_files, 0);
    let capabilities = memora_code::CodeIndex::capabilities();
    assert!(capabilities.features.iter().any(|f| f == "symbols"));
    for kind in [
        "CALLS",
        "IMPORTS",
        "USES_TYPE",
        "IMPLEMENTS",
        "READS_FIELD",
        "WRITES_FIELD",
        "HANDLES_ROUTE",
        "TESTS",
    ] {
        assert!(
            capabilities.relation_types.iter().any(|item| item == kind),
            "{capabilities:?}"
        );
    }
    let snapshot = index.snapshot_ndjson()?;
    assert!(
        snapshot.contains("\"record_type\":\"symbol\"")
            || snapshot.contains("\"record_type\": \"symbol\"")
    );
    assert!(snapshot.contains("compound-v1:"));
    assert!(
        snapshot.contains("\"record_type\":\"relation\"")
            || snapshot.contains("\"record_type\": \"relation\"")
    );
    assert!(
        snapshot.contains("\"record_type\":\"summary\""),
        "{snapshot}"
    );
    let (info, changes) = index.commit_change("HEAD")?;
    assert_eq!(info.subject, "base");
    assert!(
        changes
            .files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.kind == "added"),
        "root commit must report introduced symbols: {changes:?}"
    );
    Ok(())
}

#[test]
fn committed_snapshot_uses_revision_graph_and_ignores_worktree_edits() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn committed() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn working_tree_only() {}\n")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let snapshot = index.snapshot_revision_ndjson("HEAD")?;
    assert!(
        snapshot.contains("\"view\":\"committed_tree\""),
        "{snapshot}"
    );
    assert!(snapshot.contains("committed"), "{snapshot}");
    assert!(!snapshot.contains("working_tree_only"), "{snapshot}");
    assert!(
        snapshot.contains("\"record_type\":\"summary\""),
        "{snapshot}"
    );
    Ok(())
}

#[test]
fn studio_cold_and_cached_views_preserve_complete_export() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.ts",
        "import {x} from 'pkg';\nfunction caller(){callee();x();}\nfunction callee() {}",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let cold = index.load_studio_revision("HEAD")?;
    let warm = index.load_studio_revision("HEAD")?;
    assert!(cold.externals.is_empty());
    assert!(cold.relations.iter().any(|edge| edge.kind == "CALLS"));
    assert_eq!(
        serde_json::to_vec(&cold.relations)?,
        serde_json::to_vec(&warm.relations)?
    );
    let full = index.load_revision("HEAD")?;
    assert!(!full.externals.is_empty());
    assert_eq!(full.symbols.len(), cold.symbols.len());
    Ok(())
}

#[test]
fn typed_committed_graph_reuses_cache_and_matches_exported_facts() -> Result<()> {
    let (tmp, db) = project(&[
        ("lib.rs", "mod util;\nfn caller() { util::callee(); }\n"),
        ("util.rs", "pub fn callee() {}\n"),
        ("ignored.rs", "pub fn ignored() {}\n"),
        (".graphignore", "ignored.rs\n"),
        ("README.md", "# Example\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    // The project index may contain a different working tree or path policy.
    fs::write(root.join("lib.rs"), "fn dirty_only() {}\n")?;
    index.refresh()?;
    let graph = index.load_revision("HEAD")?;
    assert!(graph.symbols.iter().any(|symbol| symbol.name == "caller"));
    assert!(
        !graph
            .symbols
            .iter()
            .any(|symbol| symbol.name == "dirty_only")
    );
    assert!(!graph.files.contains_key("ignored.rs"));
    assert!(
        graph
            .relations
            .iter()
            .any(|relation| relation.kind == "CALLS")
    );

    // A typed read populates exactly the same persistent tree facts used by
    // exports, so the export can use them without reading/parsing blobs again.
    db.execute_batch("DROP TABLE IF EXISTS code_rev_parse;")?;
    let records = snapshot_records(&index.snapshot_revision_ndjson(&graph.rev)?)?;
    assert_eq!(records[0]["revision"], graph.rev);
    assert_eq!(
        graph
            .files
            .iter()
            .map(|(path, digest)| (path.as_str(), digest.as_str()))
            .collect::<Vec<_>>(),
        records
            .iter()
            .filter(|record| record["record_type"] == "file")
            .map(|record| (
                record["path"].as_str().unwrap(),
                record["digest"].as_str().unwrap()
            ))
            .collect::<Vec<_>>()
    );
    let expected_symbols: Vec<_> = graph
        .symbols
        .iter()
        .map(|symbol| {
            let mut record = serde_json::to_value(symbol).unwrap();
            record["record_type"] = serde_json::json!("symbol");
            record
        })
        .collect();
    assert!(
        records
            .iter()
            .filter(|record| record["record_type"] == "symbol")
            .eq(expected_symbols.iter())
    );
    let expected_relations: Vec<_> = graph
        .relations
        .iter()
        .map(|relation| {
            serde_json::json!({
                "record_type": "relation",
                "from_id": relation.from_id,
                "to_id": relation.to_id,
                "type": relation.kind,
                "line": relation.line,
                "resolution": relation.resolution,
                "confidence": relation.confidence,
                "provenance": relation.provenance,
            })
        })
        .collect();
    let actual_relations: Vec<_> = records
        .into_iter()
        .filter(|record| {
            record["record_type"] == "relation"
                && !matches!(
                    record["type"].as_str(),
                    Some("FILE_CHANGES_WITH" | "DEFINES" | "CONTAINS")
                )
        })
        .map(|mut record| {
            record.as_object_mut().unwrap().remove("evidence");
            record
        })
        .collect();
    assert_eq!(actual_relations, expected_relations);
    assert_eq!(
        db.query_row("SELECT count(*) FROM code_revision_graph", [], |row| row
            .get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='code_rev_parse'",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        0
    );
    let (_, changes) = index.commit_change("HEAD")?;
    assert!(
        changes
            .files
            .iter()
            .any(|change| change.path == "ignored.rs"),
        "the semantic diff includes tracked sources excluded from graph exports"
    );
    Ok(())
}

#[test]
fn root_diff_reuses_matching_committed_graph_and_preserves_dependents() -> Result<()> {
    let (tmp, db) = project(&[
        ("callee.py", "def target():\n    return 1\n"),
        (
            "caller.py",
            "from callee import target\ndef caller():\n    target()\n    target()\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let root_str = root.to_str().unwrap();
    let repo = GitRepo::open(root_str)?;
    let graph = CodeIndex::new(&db, root_str).load_revision("HEAD")?;
    db.execute_batch("DROP TABLE IF EXISTS code_rev_parse;")?;
    let cached = memora_code::diff_root(Some(&db), &repo, "HEAD")?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='code_rev_parse'",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        0,
        "the same tree was read without invoking the parser"
    );
    let target = cached
        .files
        .iter()
        .flat_map(|file| &file.changes)
        .find(|change| change.name == "target")
        .unwrap();
    let dependencies = graph.dependents(target.stable_id.as_deref().unwrap());
    assert_eq!(dependencies.len(), 2, "call sites, not distinct callers");
    assert_eq!(target.dependents_count, dependencies.len());
    let canonical = |mut set: memora_code::ChangeSet| {
        for file in &mut set.files {
            file.changes.sort_by(|a, b| a.stable_id.cmp(&b.stable_id));
        }
        serde_json::to_value(set).unwrap()
    };
    assert_eq!(
        canonical(cached),
        canonical(memora_code::diff_root(None, &repo, "HEAD")?)
    );
    Ok(())
}

#[test]
fn committed_graph_reuses_tree_facts_and_refreshes_checkout_and_history() -> Result<()> {
    let (tmp, db) = project(&[("a.rs", "fn alpha() {}\n"), ("b.rs", "fn beta() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    let first_checkout = root.to_str().unwrap();
    let index = CodeIndex::new(&db, first_checkout);
    let initial = index.snapshot_revision_ndjson("HEAD")?;
    assert_eq!(initial, index.snapshot_revision_ndjson("HEAD")?);
    let initial = snapshot_records(&initial)?;
    assert_eq!(initial[0]["project"], first_checkout);
    assert_eq!(cochange_count(&initial), Some(1));

    // Use a separate checkout and add two commits with a net-zero tree change.
    let worktrees = tempfile::tempdir()?;
    let linked = worktrees.path().canonicalize()?.join("linked");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    fs::write(linked.join("a.rs"), "fn alpha() { let _ = 1; }\n")?;
    fs::write(linked.join("b.rs"), "fn beta() { let _ = 1; }\n")?;
    git(&linked, &["commit", "-qam", "change both"]);
    git(&linked, &["revert", "--no-edit", "HEAD"]);
    fs::write(linked.join("a.rs"), "fn uncommitted() {}\n")?;

    db.execute_batch("DROP TABLE IF EXISTS code_rev_parse;")?;
    let linked_checkout = linked.to_str().unwrap();
    let linked_index = CodeIndex::new(&db, linked_checkout);
    let next = snapshot_records(&linked_index.snapshot_revision_ndjson("HEAD")?)?;
    assert_eq!(next[0]["tree"], initial[0]["tree"]);
    assert_ne!(next[0]["revision"], initial[0]["revision"]);
    assert_eq!(next[0]["project"], linked_checkout);
    assert_eq!(cochange_count(&next), Some(3));
    let is_static = |record: &&serde_json::Value| {
        matches!(
            record["record_type"].as_str(),
            Some("file" | "symbol" | "external")
        ) || (record["record_type"] == "relation" && record["type"] != "FILE_CHANGES_WITH")
    };
    assert!(
        next.iter()
            .filter(is_static)
            .eq(initial.iter().filter(is_static))
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='code_rev_parse'",
            [],
            |row| row.get::<_, i64>(0),
        )?,
        0,
        "a warm graph bypasses even the per-file parse cache"
    );
    Ok(())
}

fn snapshot_records(snapshot: &str) -> Result<Vec<serde_json::Value>> {
    Ok(snapshot
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?)
}

fn cochange_count(records: &[serde_json::Value]) -> Option<u64> {
    records
        .iter()
        .find(|record| record["type"] == "FILE_CHANGES_WITH")?["count"]
        .as_u64()
}

#[test]
fn committed_graph_separates_scopes_and_rebuilds_damaged_rows() -> Result<()> {
    let (tmp, db) = project(&[
        ("lib.rs", "fn root_only() {}\n"),
        ("nested/lib.rs", "fn nested_only() {}\n"),
        ("nested/other.rs", "fn other() {}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let scoped = root.join("nested");
    let full = CodeIndex::new(&db, root.to_str().unwrap());
    let nested = CodeIndex::new(&db, scoped.to_str().unwrap());
    assert_eq!(
        full.def_revision("HEAD", "root_only", None)?
            .definitions
            .len(),
        1
    );
    // Navigation warms the full graph. Capture its key before opening
    // the nested scope so corruption targets the graph we later reload.
    let key: Vec<u8> = db.query_row("SELECT key FROM code_revision_graph", [], |row| row.get(0))?;
    assert!(
        nested
            .def_revision("HEAD", "root_only", None)?
            .definitions
            .is_empty()
    );
    let nested_def = nested.def_revision("HEAD", "nested_only", None)?;
    assert_eq!(nested_def.definitions.len(), 1);
    assert_eq!(nested_def.definitions[0].path, "lib.rs");
    assert_eq!(nested_def.definitions[0].snippet, "fn nested_only() {}");
    let snapshot = snapshot_records(&nested.snapshot_revision_ndjson("HEAD")?)?;
    assert_eq!(cochange_count(&snapshot), Some(1));
    let impact = nested.impact_revision("HEAD", "nested_only", None, 1)?;
    assert_eq!(impact.cochange.len(), 1);
    assert_eq!(impact.cochange[0].path, "other.rs");
    assert_eq!(
        db.query_row("SELECT count(*) FROM code_revision_nav", [], |row| row
            .get::<_, i64>(0))?,
        2
    );
    let full_snapshot = full.snapshot_revision_ndjson("HEAD")?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM code_revision_graph", [], |row| row
            .get::<_, i64>(0))?,
        2
    );
    // An old packed JSON cache must be rejected even if the entry has a
    // valid checksum. Rebuild the same graph through the public snapshot API.
    let legacy = zstd::bulk::compress(
        br#"{"files":{},"symbols":[],"relations":[],"unresolved_calls":[],"strings":[],"externals":[],"path_selection":{"selected_source_files":0,"excluded_source_files":0},"unreadable_sources":[]}"#,
        1,
    )?;
    let mut hash = blake3::Hasher::new();
    for bytes in [&key, &legacy] {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    db.execute(
        "UPDATE code_revision_graph SET payload=?1,checksum=?2 WHERE key=?3",
        rusqlite::params![legacy, hash.finalize().as_bytes().as_slice(), key],
    )?;
    assert_eq!(full.snapshot_revision_ndjson("HEAD")?, full_snapshot);
    let repaired: Vec<u8> = db.query_row(
        "SELECT payload FROM code_revision_graph WHERE key=?",
        [&key],
        |row| row.get(0),
    )?;
    assert!(zstd::bulk::decompress(&repaired, 1024 * 1024)?.starts_with(b"MCGFACT3"));
    db.execute("UPDATE code_revision_graph SET payload=X'7B'", [])?;
    assert!(full.snapshot_revision_ndjson("HEAD")?.contains("root_only"));
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM code_revision_graph WHERE length(payload) > 1",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn indexed_revision_navigation_reuses_the_tree_and_preserves_graph_results() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "lib.rs",
            "mod util;
use util::helper;
fn entry() { first(); second(); }
fn first() { helper(); }
fn second() { helper(); }
fn repeated() {}
",
        ),
        (
            "util.rs",
            "pub fn helper() { println!(\"helper\"); }
fn repeated() {}
",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let root_str = root.to_str().unwrap();
    let indexed = CodeIndex::new(&db, root_str);
    let first = indexed.def_revision("HEAD", "entry", None)?;
    assert_eq!(first.definitions.len(), 1);

    db.execute_batch("DROP TABLE IF EXISTS code_rev_parse;")?;
    fs::write(root.join("lib.rs"), "fn dirty() {}")?;
    git(&root, &["commit", "-q", "--allow-empty", "-m", "same tree"]);
    let uncached = Connection::open_in_memory()?;
    uncached.execute_batch("PRAGMA query_only=ON")?;
    let graph = CodeIndex::new(&uncached, root_str);

    let next = indexed.def_revision("HEAD", "entry", None)?;
    assert_ne!(first.revision, next.revision);
    for (name, file) in [
        ("repeated", None),
        ("repeated", Some("util.rs")),
        ("dirty", None),
    ] {
        assert_eq!(
            serde_json::to_value(indexed.def_revision("HEAD", name, file)?)?,
            serde_json::to_value(graph.def_revision("HEAD", name, file)?)?,
        );
    }
    for (name, relation, direction) in [
        ("entry", "CALLS", "out"),
        ("helper", "calls", "in"),
        ("helper", "ALL", "both"),
        ("entry", "IMPORTS", "out"),
        ("entry", "unknown", "out"),
    ] {
        assert_eq!(
            serde_json::to_value(
                indexed.graph_neighbors_revision("HEAD", name, None, relation, direction, 4)?
            )?,
            serde_json::to_value(
                graph.graph_neighbors_revision("HEAD", name, None, relation, direction, 4)?
            )?,
            "{name} {relation} {direction}",
        );
    }
    let expected = serde_json::to_value(graph.explain_revision("HEAD", "first", None)?)?;
    assert_eq!(
        serde_json::to_value(indexed.explain_revision("HEAD", "first", None)?)?,
        expected
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='code_rev_parse'",
            [],
            |row| row.get::<_, i64>(0),
        )?,
        0,
        "indexed navigation does not parse blobs again",
    );

    db.execute_batch("DROP TABLE code_revision_nav_edge;")?;
    assert_eq!(
        serde_json::to_value(indexed.explain_revision("HEAD", "first", None)?)?,
        expected
    );
    assert!(
        db.query_row("SELECT count(*) FROM code_revision_nav_edge", [], |row| row
            .get::<_, i64>(0))?
            > 0
    );
    Ok(())
}

#[test]
fn committed_graph_retries_when_a_tree_blob_becomes_available() -> Result<()> {
    let (tmp, db) = project(&[("main.rs", "fn restored() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    let blob = Command::new("git")
        .current_dir(&root)
        .args(["rev-parse", "HEAD:main.rs"])
        .output()?;
    assert!(blob.status.success());
    let hash = std::str::from_utf8(&blob.stdout)?.trim_end();
    let object = root.join(".git/objects").join(&hash[..2]).join(&hash[2..]);
    let backup = root.join("saved-blob");
    fs::rename(&object, &backup)?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    assert!(index.def_revision("HEAD", "restored", None).is_err());
    fs::rename(backup, object)?;
    assert_eq!(
        index
            .def_revision("HEAD", "restored", None)?
            .definitions
            .len(),
        1
    );
    Ok(())
}

#[test]
fn committed_path_rules_select_the_same_files_for_navigation_and_exports() -> Result<()> {
    let (tmp, db) = project(&[
        ("main.rs", "fn run() { hidden(); generated(); visible(); }"),
        ("hidden.rs", "fn hidden() {}"),
        ("out/generated.rs", "fn generated() {}"),
        ("out/retained.rs", "fn retained() {}"),
        ("nested/local.rs", "fn local() {}"),
        ("visible.rs", "fn visible() {}"),
    ])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join(".gitignore"), "out/*\n!out/retained.rs\n")?;
    fs::write(root.join("nested/.gitignore"), "/local.rs\n")?;
    fs::write(root.join(".graphignore"), "/hidden.rs\n")?;
    git(
        &root,
        &["add", ".gitignore", ".graphignore", "nested/.gitignore"],
    );
    git(&root, &["commit", "-qm", "Commit graph path rules"]);
    fs::write(root.join(".graphignore"), "/visible.rs\n")?;

    let index = CodeIndex::new(&db, root.to_str().unwrap());
    assert_eq!(
        index
            .def_revision("HEAD~", "hidden", None)?
            .definitions
            .len(),
        1
    );
    for name in ["hidden", "generated", "local"] {
        assert!(
            index
                .def_revision("HEAD", name, None)?
                .definitions
                .is_empty(),
            "{name}"
        );
    }
    for name in ["visible", "retained"] {
        assert_eq!(
            index.def_revision("HEAD", name, None)?.definitions.len(),
            1,
            "{name}"
        );
    }

    let ignores = ["exclude.txt".into()];
    let includes = ["allow.txt".into()];
    fs::write(root.join("exclude.txt"), "/visible.rs\n")?;
    fs::write(root.join("allow.txt"), "/out/\n!/out/retained.rs\n")?;
    let explicit_index = || -> Result<_> {
        Ok(CodeIndex::new(&db, root.to_str().unwrap())
            .with_revision_path_rules(RevisionPathRules::from_files(&root, &ignores, &includes)?))
    };
    let explicit = explicit_index()?;
    let snapshot = snapshot_records(&explicit.snapshot_revision_ndjson("HEAD")?)?;
    assert_eq!(snapshot[0]["path_selection"]["selected_source_files"], 2);
    assert_eq!(snapshot[0]["path_selection"]["excluded_source_files"], 4);
    let paths: Vec<_> = snapshot
        .iter()
        .filter(|item| item["record_type"] == "file")
        .map(|item| item["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["main.rs", "out/generated.rs"]);
    let impact = explicit.impact_revision("HEAD", "run", None, 1)?;
    assert_eq!(impact.callees.len(), 1);
    assert_eq!(impact.callees[0].symbol.name, "generated");
    assert_eq!(impact.cochange.len(), 1);
    assert_eq!(impact.cochange[0].path, "out/generated.rs");

    // Change a caller's rules in place without changing the commit or tree.
    fs::write(root.join("allow.txt"), "/hidden.rs\n")?;
    let updated = explicit_index()?;
    assert_eq!(
        updated
            .def_revision("HEAD", "hidden", None)?
            .definitions
            .len(),
        1
    );
    assert!(
        updated
            .def_revision("HEAD", "generated", None)?
            .definitions
            .is_empty()
    );
    assert_eq!(
        explicit
            .def_revision("HEAD", "generated", None)?
            .definitions
            .len(),
        1
    );
    fs::remove_file(root.join("allow.txt"))?;
    assert!(explicit_index().is_err());
    Ok(())
}

#[test]
fn invalid_committed_path_rules_cannot_be_silently_skipped() -> Result<()> {
    let (tmp, db) = project(&[("main.rs", "fn keep() {}"), (".graphignore", "main.rs\0")])?;
    let root = tmp.path().canonicalize()?;
    let error = CodeIndex::new(&db, root.to_str().unwrap())
        .snapshot_revision_ndjson("HEAD")
        .unwrap_err();
    assert!(error.to_string().contains(".graphignore"), "{error:#}");
    Ok(())
}

#[test]
fn committed_definition_reads_only_the_selected_revision_and_symbol() -> Result<()> {
    let old = "fn before() {}\nfn choose() {\n    old_branch();\n}\nfn after() {}";
    let (tmp, db) = project(&[("lib.rs", old), ("other.rs", "fn choose() {}")])?;
    let root = tmp.path().canonicalize()?;
    let changed = format!("fn choose() {{\n{}}}", "    new_branch();\n".repeat(60));
    fs::write(root.join("lib.rs"), changed)?;
    git(&root, &["commit", "-qam", "change branch"]);
    fs::write(root.join("lib.rs"), "fn choose() { dirty(); }")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let ambiguous = index.def_revision("HEAD", "choose", None)?;
    assert_eq!(ambiguous.definitions.len(), 2);
    assert!(
        ambiguous
            .definitions
            .iter()
            .all(|card| card.snippet.is_empty())
    );
    for _ in 0..2 {
        let base = index.def_revision("HEAD^", "choose", Some("lib.rs"))?;
        let tip = index.def_revision("HEAD", "choose", Some("lib.rs"))?;
        assert_eq!(
            base.definitions[0].snippet,
            "fn choose() {\n    old_branch();\n}"
        );
        assert_eq!(tip.definitions[0].snippet.lines().count(), 40);
        assert!(tip.definitions[0].snippet.contains("new_branch();"));
        assert!(!tip.definitions[0].snippet.contains("dirty"));
    }
    Ok(())
}

#[test]
fn committed_interactive_queries_use_the_revision_graph() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn callee() {}\nfn caller() { callee(); }\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn working_tree_only() {}\n")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());

    let definition = index.def_revision("HEAD", "callee", None)?;
    assert_eq!(definition.definitions.len(), 1);
    assert_eq!(definition.definitions[0].path, "lib.rs");
    assert_eq!(index.def("callee", None)?.definitions.len(), 0);

    let explained = index.explain_revision("HEAD", "callee", None)?;
    assert!(
        explained
            .callers
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );

    let neighbors = index.graph_neighbors_revision("HEAD", "callee", None, "CALLS", "in", 1)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );

    let impact = index.impact_revision("HEAD", "callee", None, 1)?;
    assert!(
        impact
            .callers
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );
    assert_eq!(impact.dependents_evidence, "committed_tree_graph");
    Ok(())
}

fn records_of(snapshot: &str, kind: &str) -> Vec<serde_json::Value> {
    snapshot
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|record| record["record_type"] == kind)
        .collect()
}

#[test]
fn compact_snapshot_projects_symbol_locations_and_call_evidence() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full};
    let (tmp, db) = project(&[
        ("a.rs", "fn target() {}\n\nfn caller() { target(); }\n"),
        ("unreadable.rs", "\0"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());

    for profile in [Full, Fast] {
        let mut data = Vec::new();
        index.write_compact_snapshot(Some("HEAD"), profile, &mut data)?;
        let rows: Vec<serde_json::Value> = std::str::from_utf8(&data)?
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?;
        assert_eq!(rows[0][0], "h");
        assert_eq!(rows[0][1], 1);
        assert_eq!(rows[0][2]["profile"], profile.as_str());
        let summary = rows.last().unwrap();
        assert_eq!(summary[0], "m");
        assert_eq!(summary[1]["stats"]["symbols"], 2);
        assert_eq!(
            summary[1]["partial_failures"][0]["file_path"],
            "unreadable.rs"
        );

        let mut dictionary = vec![""];
        let mut caller = None;
        let mut call_count = 0;
        for row in &rows[1..rows.len() - 1] {
            let lookup = |i: &serde_json::Value| dictionary[i.as_u64().unwrap() as usize];
            match row[0].as_str() {
                Some("d") => {
                    assert_eq!(row[1], dictionary.len());
                    dictionary.extend(
                        row[2]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_str().unwrap()),
                    );
                }
                Some("s") if lookup(&row[4]) == "caller" => {
                    assert_eq!(lookup(&row[6]), "a.rs");
                    assert_eq!(row[7], 3);
                    assert_eq!(row[8], 3);
                    caller = Some(row[1].clone());
                }
                Some("r") if lookup(&row[3]) == "CALLS" => {
                    call_count += 1;
                    assert_eq!(Some(&row[1]), caller.as_ref());
                    if profile == Full {
                        assert_eq!(lookup(&row[9][0][1]), "a.rs");
                        assert_eq!(row[9][0][2], 3);
                    } else {
                        assert_eq!(row[9], serde_json::json!([]));
                    }
                }
                _ => {}
            }
        }
        assert_eq!(call_count, 1);
        let mut warm = Vec::new();
        index.write_compact_snapshot(Some("HEAD"), profile, &mut warm)?;
        assert_eq!(data, warm);
    }
    Ok(())
}

#[test]
fn scip_snapshot_exports_navigation_with_the_committed_package_version() -> Result<()> {
    use memora_code::IndexProfile::Full;
    use protobuf::Message;
    use scip::{
        symbol::parse_symbol,
        types::{Index, SymbolRole},
    };
    let (tmp, db) = project(&[
        (
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"1.2.3\"\n",
        ),
        ("lib.rs", "fn target() {}\nfn caller() { target(); }\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"2.0.0\"\n",
    )?;
    let graph = CodeIndex::new(&db, root.to_str().unwrap());
    for (revision, version) in [(Some("HEAD"), "1.2.3"), (None, "2.0.0")] {
        let mut bytes = Vec::new();
        let report = graph.write_scip_snapshot(revision, Full, &mut bytes)?;
        let index = Index::parse_from_bytes(&bytes)?;
        let document = index
            .documents
            .iter()
            .find(|doc| doc.relative_path == "lib.rs")
            .unwrap();
        let target = document
            .symbols
            .iter()
            .find(|symbol| symbol.display_name == "target")
            .unwrap();
        let parsed = parse_symbol(&target.symbol).expect("valid SCIP symbol identifier");
        assert_eq!(parsed.package.version, version);
        assert!(document.occurrences.iter().any(|occurrence| {
            occurrence.symbol == target.symbol
                && occurrence.symbol_roles == SymbolRole::Definition as i32
                && occurrence.range == [0, 0, 1, 0]
        }));
        assert!(document.occurrences.iter().any(|occurrence| {
            occurrence.symbol == target.symbol
                && occurrence.symbol_roles == 0
                && occurrence.range == [1, 0, 2, 0]
        }));
        assert_eq!(report["worktree_snapshot"], revision.is_none());
        assert_eq!(report["emitted_definitions"], 2);
    }
    Ok(())
}

#[test]
fn snapshot_profiles_share_inventory_and_isolate_committed_caches() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    let (tmp, db) = project(&[
        ("lib.rs", "fn callee() {}\nfn caller() { callee(); }\n"),
        ("Model.java", "class Model { int value() { return 1; } }\n"),
        (
            "storage.sql",
            "CREATE TABLE customer (id INTEGER PRIMARY KEY);\n",
        ),
        (
            "api.proto",
            "syntax = \"proto3\"; message Request {} service Api { rpc Get(Request) returns (Request); }\n",
        ),
        (
            "api.graphql",
            "type Query { item: Item }\ntype Item { id: ID }\n",
        ),
        ("app/Dockerfile", "FROM scratch\n"),
        ("build/Dockerfile", "FROM scratch\n"),
        ("oversized-or-binary.rs", "\0"),
        (".graphignore", "excluded.rs\n"),
        ("excluded.rs", "fn excluded() {}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let syntax = index.snapshot_revision_ndjson_profile("HEAD", SyntaxOnly)?;
    assert_eq!(
        syntax,
        index.snapshot_revision_ndjson_profile("HEAD", SyntaxOnly)?
    );
    let cached: i64 = db.query_row("SELECT count(*) FROM code_revision_graph", [], |row| {
        row.get(0)
    })?;
    assert_eq!(cached, 1);
    let compiled: i64 = db.query_row(
        "SELECT count(*) FROM code_rev_parse WHERE lang NOT LIKE 'syntax:%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        compiled, 0,
        "syntax exports populate only the syntax parse cache"
    );

    let fast = index.snapshot_revision_ndjson_profile("HEAD", Fast)?;
    let full_parses: i64 = db.query_row(
        "SELECT count(*) FROM code_rev_parse WHERE lang NOT LIKE 'syntax:%' AND lang NOT LIKE 'fast:%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(full_parses, 0);
    let full = index.snapshot_revision_ndjson_profile("HEAD", Full)?;
    for (snapshot, profile) in [(&full, Full), (&fast, Fast), (&syntax, SyntaxOnly)] {
        let header = &records_of(snapshot, "header")[0];
        assert_eq!(header["profile"], profile.as_str());
        assert_eq!(
            header["relation_set"],
            serde_json::json!(profile.relation_set())
        );
        for record_type in ["file", "symbol"] {
            assert_eq!(
                records_of(snapshot, record_type),
                records_of(&full, record_type)
            );
        }
    }
    let header = &records_of(&syntax, "header")[0];
    assert_eq!(header["warnings"][0]["path"], "oversized-or-binary.rs");
    assert_eq!(header["partial_failures"], 1);
    assert!(!syntax.contains("file:excluded.rs"));
    let symbols = records_of(&syntax, "symbol");
    for path in [
        "lib.rs",
        "Model.java",
        "storage.sql",
        "api.proto",
        "api.graphql",
        "app/Dockerfile",
        "build/Dockerfile",
    ] {
        assert!(
            symbols.iter().any(|symbol| symbol["path"] == path),
            "{path}"
        );
    }
    for path in ["app", "build"] {
        assert!(
            symbols
                .iter()
                .any(|symbol| symbol["qualified"] == format!("dockerfile:{path}/Dockerfile"))
        );
    }
    let edges = records_of(&syntax, "relation");
    assert!(
        edges
            .iter()
            .all(|edge| edge["type"] == "DEFINES" || edge["type"] == "CONTAINS")
    );
    assert!(records_of(&syntax, "external").is_empty());
    for symbol in &symbols {
        assert!(edges.iter().any(|edge| edge["type"] == "DEFINES"
            && edge["from_id"] == format!("file:{}", symbol["path"].as_str().unwrap())
            && edge["to_id"] == symbol["id"]));
    }
    let model = symbols
        .iter()
        .find(|symbol| symbol["qualified"] == "Model")
        .unwrap();
    let value = symbols
        .iter()
        .find(|symbol| symbol["qualified"] == "Model::value")
        .unwrap();
    let containment = index.edges_revision_ndjson_profile(
        "HEAD",
        model["id"].as_str(),
        value["id"].as_str(),
        Some("CONTAINS"),
        SyntaxOnly,
    )?;
    assert_eq!(records_of(&containment, "relation").len(), 1);
    assert!(
        !index
            .symbols_revision_ndjson_profile("HEAD", Some("lib.rs"), SyntaxOnly)?
            .is_empty()
    );
    assert!(fast.contains("\"type\":\"CALLS\""));
    assert!(
        index
            .explain_revision("HEAD", "caller", Some("lib.rs"))?
            .callees
            .iter()
            .any(|neighbor| neighbor.symbol.name == "callee")
    );
    let cached: i64 = db.query_row("SELECT count(*) FROM code_revision_graph", [], |row| {
        row.get(0)
    })?;
    assert_eq!(cached, 3);
    assert_eq!(
        db.query_row("SELECT count(*) FROM code_revision_nav", [], |row| row
            .get::<_, i64>(0))?,
        1
    );
    assert_eq!(fast, index.snapshot_revision_ndjson_profile("HEAD", Fast)?);
    assert_eq!(
        syntax,
        index.snapshot_revision_ndjson_profile("HEAD", SyntaxOnly)?
    );
    Ok(())
}

#[test]
fn fast_snapshot_links_only_supported_unambiguous_targets() -> Result<()> {
    use memora_code::IndexProfile::Fast;
    let (tmp, db) = project(&[
        (".graphignore", "hidden.ts\n"),
        ("go.mod", "module example.com/fixture\n"),
        (
            "pkg/helpers.go",
            "package pkg\nfunc Public() {}\nfunc local() {}\n",
        ),
        (
            "pkg/runner.go",
            "package pkg\nfunc Run() { local(); TestOnly() }\n",
        ),
        (
            "pkg/helpers_test.go",
            "package pkg\nfunc TestOnly() {}\nfunc TestCaller() { local(); TestOnly() }\n",
        ),
        (
            "pkg/external_test.go",
            "package pkg_test\nfunc External() {}\n",
        ),
        ("mixed/a.go", "package first\nfunc Public() {}\n"),
        ("mixed/b.go", "package second\n"),
        (
            "main.go",
            concat!(
                "package main\nimport (p \"example.com/fixture/pkg\"; m \"example.com/fixture/mixed\"; e \"external.com/pkg\")\n",
                "func Main() { p.Public(); p.local(); p.TestOnly(); p.External(); m.Public(); e.Public() }\n",
                "func Shadow(p Caller) { p.Public() }\n",
            ),
        ),
        ("api.ts", "export function run() {}\n"),
        ("hidden.ts", "export function removed() {}\n"),
        (
            "runner.ts",
            concat!(
                "import { run as invoke } from './api';\nimport { removed } from './hidden';\n",
                "function local() {}\nfunction duplicate() {}\nfunction duplicate() {}\n",
                "function caller() { local(); invoke(); duplicate(); removed(); }\n",
                "function shadowed(invoke: () => void) { invoke(); }\n",
                "function rebind() { const local = factory(); local(); }\n",
            ),
        ),
        (
            "Model.java",
            "class Model { void build() { new Model(); } }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let worktree_index = CodeIndex::new(&db, root.to_str().unwrap()).with_revision_path_rules(
        RevisionPathRules::from_files(&root, &[".graphignore".into()], &[])?,
    );
    for snapshot in [
        worktree_index.snapshot_ndjson_profile(Fast)?,
        index.snapshot_revision_ndjson_profile("HEAD", Fast)?,
    ] {
        let symbols = records_of(&snapshot, "symbol");
        let id = |path: &str, name: &str| {
            symbols
                .iter()
                .find(|s| s["path"] == path && s["name"] == name)
                .unwrap_or_else(|| panic!("missing symbol {path} {name}"))["id"]
                .as_str()
                .unwrap()
        };
        let calls: Vec<_> = records_of(&snapshot, "relation")
            .into_iter()
            .filter(|edge| matches!(edge["type"].as_str(), Some("CALLS" | "CONSTRUCTS")))
            .collect();
        for (src, dst, kind, resolution) in [
            (
                id("runner.ts", "caller"),
                id("runner.ts", "local"),
                "CALLS",
                "exact",
            ),
            (
                id("runner.ts", "caller"),
                id("api.ts", "run"),
                "CALLS",
                "import_resolved",
            ),
            (
                id("main.go", "Main"),
                id("pkg/helpers.go", "Public"),
                "CALLS",
                "import_resolved",
            ),
            (
                id("pkg/runner.go", "Run"),
                id("pkg/helpers.go", "local"),
                "CALLS",
                "package",
            ),
            (
                id("pkg/helpers_test.go", "TestCaller"),
                id("pkg/helpers.go", "local"),
                "CALLS",
                "package",
            ),
            (
                id("pkg/helpers_test.go", "TestCaller"),
                id("pkg/helpers_test.go", "TestOnly"),
                "CALLS",
                "exact",
            ),
            (
                id("Model.java", "build"),
                id("Model.java", "Model"),
                "CONSTRUCTS",
                "exact",
            ),
        ] {
            assert!(
                calls.iter().any(|edge| edge["from_id"] == src
                    && edge["to_id"] == dst
                    && edge["type"] == kind
                    && edge["resolution"] == resolution
                    && edge.get("provenance").is_none()),
                "missing {src} {kind} {dst}\n{calls:#?}"
            );
        }
        assert_eq!(calls.len(), 7, "unexpected call targets {calls:#?}");
    }
    Ok(())
}

#[test]
fn working_syntax_snapshot_reports_fresh_structure_without_refreshing_index() -> Result<()> {
    use memora_code::IndexProfile::SyntaxOnly;
    let (tmp, db) = project(&[
        ("lib.rs", "struct Api;\nimpl Api { fn previous() {} }\n"),
        ("unreadable.rs", "fn missing() {}\n"),
        ("Cargo.toml", "[package]\nname = \"fixture\"\n"),
        ("README.md", "README\n"),
        (".gitignore", "hidden.rs\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    fs::write(
        root.join("lib.rs"),
        "struct Api;\nimpl Api { fn current() {} }\n",
    )?;
    fs::remove_file(root.join("unreadable.rs"))?;
    fs::write(root.join("hidden.rs"), "fn hidden() {}\n")?;
    let snapshot = index.snapshot_ndjson_profile(SyntaxOnly)?;
    let sqlite_tables: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        sqlite_tables, 0,
        "syntax export does not refresh the working-tree index"
    );
    let header = &records_of(&snapshot, "header")[0];
    assert_eq!(header["warnings"][0]["path"], "unreadable.rs");
    assert_eq!(header["partial_failures"], 1);
    assert_eq!(
        records_of(&snapshot, "summary")[0]["completeness"]["indexed_files"],
        1
    );
    let syntax_files = records_of(&snapshot, "file");
    assert_eq!(syntax_files.len(), 3);
    let mut syntax_symbols = records_of(&snapshot, "symbol");
    assert!(
        syntax_symbols
            .iter()
            .any(|symbol| symbol["qualified"] == "Api::current")
    );
    assert!(!snapshot.contains("Api::previous"));
    let full = index.snapshot_ndjson()?;
    let mut full_symbols = records_of(&full, "symbol");
    syntax_symbols.sort_by_key(|symbol| symbol["id"].to_string());
    full_symbols.sort_by_key(|symbol| symbol["id"].to_string());
    assert_eq!(syntax_symbols, full_symbols);
    assert_eq!(syntax_files, records_of(&full, "file"));
    Ok(())
}

#[test]
fn working_graph_rules_select_before_linking_and_keep_the_regular_index() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    let (tmp, db) = project(&[
        (
            "entry.py",
            "from backend import target\n\ndef caller():\n    target()\n",
        ),
        ("backend.py", "def target():\n    pass\n"),
        (".gitignore", "generated.py\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("generated.py"), "def generated(): pass\n")?;
    git(&root, &["add", "-f", "generated.py"]);
    fs::write(root.join("untracked.py"), "def untracked(): pass\n")?;
    let project = root.to_str().unwrap();
    let regular = CodeIndex::new(&db, project);
    let before = regular.snapshot_ndjson()?;
    assert!(!before.contains("generated.py"));
    assert!(
        records_of(&before, "relation")
            .iter()
            .any(|edge| edge["type"] == "CALLS")
    );

    let scoped =
        CodeIndex::new(&db, project).with_revision_path_rules(RevisionPathRules::from_patterns(
            &["/backend.py".into(), "/generated.py".into()],
            &["/generated.py".into(), "/untracked.py".into()],
        )?);
    for profile in [Full, Fast, SyntaxOnly] {
        let output = scoped.snapshot_ndjson_profile(profile)?;
        let paths: Vec<_> = records_of(&output, "file")
            .into_iter()
            .map(|record| record["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(paths, ["entry.py", "generated.py"]);
        assert!(
            !records_of(&output, "relation")
                .iter()
                .any(|edge| edge["type"] == "CALLS")
        );
        assert!(
            records_of(&output, "header")[0]["warnings"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    assert!(scoped.symbols_ndjson(Some("backend.py"))?.is_empty());
    assert!(
        !scoped
            .edges_ndjson(Some("file:generated.py"), None, Some("DEFINES"))?
            .is_empty()
    );
    assert_eq!(before, regular.snapshot_ndjson()?);
    Ok(())
}

#[test]
fn snapshot_exports_historical_file_cochange_edges() -> Result<()> {
    let (tmp, db) = project(&[("a.rs", "fn a() {}\n"), ("b.rs", "fn b() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("a.rs"), "fn a() { 1; }\n")?;
    fs::write(root.join("b.rs"), "fn b() { 1; }\n")?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "paired edit"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("FILE_CHANGES_WITH"), "{snapshot}");
    assert!(snapshot.contains("file:a.rs"), "{snapshot}");
    assert!(snapshot.contains("file:b.rs"), "{snapshot}");
    Ok(())
}

#[test]
fn neighbors_stay_inside_the_selected_file() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "a.rs",
            "fn work() {\n    1;\n}\nfn caller_a() {\n    work();\n}\n",
        ),
        (
            "b.rs",
            "fn work() {\n    2;\n}\nfn caller_b() {\n    work();\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let neighbors = index.graph_neighbors("work", Some("a.rs"), "CALLS", "in", 1)?;
    assert_eq!(neighbors.definitions.len(), 1);
    assert!(
        neighbors
            .neighbors
            .iter()
            .all(|n| n.symbol.path == "a.rs" && n.symbol.name == "caller_a"),
        "{neighbors:?}"
    );
    Ok(())
}

#[test]
fn body_only_refresh_reparses_one_file_and_relinks_fewer_calls() -> Result<()> {
    let mut files = Vec::new();
    files.push(("hub.rs".to_string(), "fn hub() {\n    1;\n}\n".to_string()));
    for i in 0..12 {
        files.push((
            format!("f{i}.rs"),
            format!("fn f{i}() {{\n    crate_marker();\n}}\nfn crate_marker() {{}}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (tmp, db) = project(&refs)?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let full = index.refresh()?;
    assert!(full.parsed >= 13);
    fs::write(root.join("hub.rs"), "fn hub() {\n    2;\n}\n")?;
    let started = Instant::now();
    let incremental = index.refresh()?;
    let elapsed = started.elapsed();
    assert_eq!(incremental.parsed, 1, "{incremental:?}");
    assert_eq!(incremental.updated, 1);
    assert!(incremental.incremental);
    assert!(
        incremental.relinked_calls < full.linked_calls.max(1) || incremental.relinked_calls <= 4,
        "incremental relink {} vs full linked {}",
        incremental.relinked_calls,
        full.linked_calls
    );
    let _ = elapsed;
    fs::write(
        root.join("hub.rs"),
        "fn hub() {\n    2;\n}\nfn added() {\n    hub();\n}\n",
    )?;
    let added = index.refresh()?;
    assert_eq!(added.parsed, 1);
    assert_eq!(added.updated, 1);
    let def = index.def("added", None)?;
    assert_eq!(def.definitions.len(), 1);
    let impact = index.impact("hub", None, 1)?;
    assert!(
        impact.callers.iter().any(|n| n.symbol.name == "added"),
        "{impact:?}"
    );
    Ok(())
}

#[test]
fn importers_do_not_inflate_with_unrelated_symbols() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/lib.rs",
            "pub mod api;\npub fn target() {\n    1;\n}\npub fn unrelated() {\n    2;\n}\n",
        ),
        (
            "src/api.rs",
            "use crate::target;\npub fn uses() {\n    target();\n}\npub fn idle_a() {\n    1;\n}\npub fn idle_b() {\n    2;\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let impact = index.impact("target", Some("src/lib.rs"), 1)?;
    assert!(
        impact.importers.len() <= 2,
        "importing file symbols inflated importers: {impact:?}"
    );
    assert!(
        impact
            .importers
            .iter()
            .all(|s| s.path == "src/api.rs" && (s.name == "uses" || s.kind == "file")),
        "{impact:?}"
    );
    assert!(
        impact.dependents_count < 4,
        "dependents_count inflated: {impact:?}"
    );
    let unrelated = index.impact("unrelated", Some("src/lib.rs"), 1)?;
    assert!(
        unrelated.importers.is_empty(),
        "wildcard-free named import should not attach unrelated: {unrelated:?}"
    );
    Ok(())
}

#[test]
fn wildcard_import_does_not_match_unrelated_target_symbols() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/lib.rs",
            "pub mod api;\npub fn target() {\n    1;\n}\npub fn unrelated() {\n    2;\n}\n",
        ),
        (
            "src/api.rs",
            "use crate::*;\npub fn uses() {\n    target();\n}\npub fn idle() {\n    3;\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let unrelated = index.impact("unrelated", Some("src/lib.rs"), 1)?;
    assert!(
        unrelated
            .importers
            .iter()
            .all(|s| s.name != "idle" && s.name != "uses"),
        "{unrelated:?}"
    );
    Ok(())
}

#[test]
fn revision_diff_resolves_cross_file_imported_calls() -> Result<()> {
    let (tmp, db) = project(&[
        ("src/lib.rs", "pub mod util;\npub mod app;\n"),
        ("src/util.rs", "pub fn work() {\n    1;\n}\n"),
        (
            "src/app.rs",
            "use crate::util::work;\npub fn run() {\n    work();\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("src/util.rs"), "pub fn work() {\n    2;\n}\n")?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit work"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let (_, changes) = index.commit_change("HEAD")?;
    let work = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "work")
        .expect("work change");
    assert!(
        work.dependents_count >= 1,
        "cross-file imported call was not resolved: {changes:?}"
    );
    Ok(())
}

#[test]
fn batch_blob_reads_do_not_deadlock_and_skip_oversized_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    let mut paths = Vec::new();
    for i in 0..240 {
        let name = format!("f{i}.rs");
        fs::write(
            root.join(&name),
            format!("fn f{i}() {{\n    {}\n}}\n", "x".repeat(2048)),
        )?;
        paths.push(name);
    }
    fs::write(
        root.join("huge.rs"),
        format!("fn huge() {{}}\n{}", "y".repeat(1_200_000)),
    )?;
    paths.push("huge.rs".into());
    fs::write(root.join("-api.rs"), "fn api() {}\n")?;
    paths.push("-api.rs".into());
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "many"]);
    let repo = GitRepo::open(root.canonicalize()?.to_str().unwrap())?;
    let started = Instant::now();
    let blobs = repo.blobs("HEAD", &paths)?;
    assert!(started.elapsed().as_secs() < 20, "batch blob read stalled");
    assert_eq!(blobs.len(), 241);
    assert!(blobs.get("f0.rs").unwrap().contains("fn f0"));
    assert!(blobs.get("-api.rs").unwrap().contains("fn api"));
    assert!(!blobs.contains_key("huge.rs"));
    Ok(())
}

#[test]
fn same_line_calls_keep_distinct_revision_targets() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "fn alpha() {}\nfn beta() {}\nfn caller() { alpha(); beta(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "fn alpha() { let _ = 1; }\nfn beta() { let _ = 2; }\nfn caller() { alpha(); beta(); }\n",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit bodies"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let (_, changes) = index.commit_change("HEAD")?;
    let alpha = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "alpha")
        .expect("alpha");
    let beta = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "beta")
        .expect("beta");
    assert_eq!(alpha.dependents_count, 1, "{changes:?}");
    assert_eq!(beta.dependents_count, 1, "{changes:?}");
    Ok(())
}

#[test]
fn vendor_directories_are_skipped_during_indexing() -> Result<()> {
    let (tmp, db) = project(&[
        ("src/lib.rs", "pub fn kept() {}\n"),
        ("vendor/dep.rs", "pub fn vendored_symbol() {}\n"),
        ("desktop/vendor/lib.rs", "pub fn nested_vendor() {}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("kept"), "{snapshot}");
    assert!(!snapshot.contains("vendored_symbol"), "{snapshot}");
    assert!(!snapshot.contains("nested_vendor"), "{snapshot}");
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let files = repo.source_files("HEAD")?;
    assert!(files.iter().any(|p| p == "src/lib.rs"));
    assert!(files.iter().all(|p| !p.contains("vendor/")));
    Ok(())
}

#[test]
fn equivalent_extraction_keeps_graph_rows_and_advances_the_worktree_digest() -> Result<()> {
    let (tmp, db) = project(&[
        ("lib.rs", "mod util;\nfn entry() { util::target(); }\n"),
        ("util.rs", "pub fn target() {}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let project = root.to_str().unwrap();
    let index = CodeIndex::new(&db, project);
    assert_eq!(index.refresh()?.linked_calls, 1);
    let indexed_file = || {
        db.query_row(
            "SELECT f.id,s.id,f.digest,b.digest FROM code_file f
             JOIN code_symbol s ON s.file=f.id JOIN code_blob_ref r ON r.file=f.id
             JOIN code_blob b ON b.id=r.blob WHERE f.path='util.rs' AND s.name='target'",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
    };
    let (file, symbol, digest, _) = indexed_file()?;
    fs::write(
        root.join("util.rs"),
        "pub fn target() {}\n// Trailing note.\n",
    )?;
    let report = index.refresh()?;
    assert_eq!(
        (report.parsed, report.updated, report.relinked_calls),
        (1, 1, 0)
    );
    assert_eq!(report.changed_paths, ["util.rs"]);
    assert_eq!(report.linked_calls, 1);
    let (current_file, current_symbol, current_digest, blob_digest) = indexed_file()?;
    assert_eq!((current_file, current_symbol), (file, symbol));
    assert_ne!(current_digest, digest);
    assert_eq!(current_digest, blob_digest);
    assert_eq!(index.refresh()?.updated, 0);
    let clean = Connection::open_in_memory()?;
    let rebuilt = CodeIndex::new(&clean, project);
    assert_eq!(index.snapshot_ndjson()?, rebuilt.snapshot_ndjson()?);

    // Updating the location keeps the symbol ID and restores its incoming call.
    fs::write(
        root.join("util.rs"),
        "\npub fn target() {}\n// Trailing note.\n",
    )?;
    let report = index.refresh()?;
    assert_eq!(report.relinked_calls, 1, "{report:?}");
    let (current_file, current_symbol, _, _) = indexed_file()?;
    assert_eq!((current_file, current_symbol), (file, symbol));
    let target = index.def("target", Some("util.rs"))?;
    assert_eq!(target.definitions[0].start, 2);
    let clean = Connection::open_in_memory()?;
    assert_eq!(
        index.snapshot_ndjson()?,
        CodeIndex::new(&clean, project).snapshot_ndjson()?
    );
    Ok(())
}

#[test]
fn body_edit_rewrites_only_the_changed_symbol_and_matches_a_rebuild() -> Result<()> {
    let (tmp, db) = project(&[
        ("lib.rs", "mod util;\nfn entry() { util::target(); }\n"),
        (
            "util.rs",
            "pub fn target() { leaf(); }\nfn keep() { leaf(); }\nfn leaf() {}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let project = root.to_str().unwrap();
    let index = CodeIndex::new(&db, project);
    assert_eq!(index.refresh()?.linked_calls, 3);
    db.execute_batch(
        "CREATE TEMP TABLE deleted_symbols(id INTEGER NOT NULL, name TEXT NOT NULL);
         CREATE TEMP TRIGGER capture_symbol_delete AFTER DELETE ON code_symbol BEGIN
           INSERT INTO deleted_symbols VALUES(old.id,old.name);
         END;",
    )?;
    let rows = || -> Result<Vec<(i64, String)>> {
        Ok(db
            .prepare("SELECT id,name FROM code_symbol ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let before = rows()?;
    fs::write(
        root.join("util.rs"),
        "pub fn target() {}\nfn keep() { leaf(); }\nfn leaf() {}\n",
    )?;
    let report = index.refresh()?;
    assert_eq!((report.parsed, report.linked_calls), (1, 2));
    assert_eq!(rows()?, before);
    let rewritten = db
        .prepare("SELECT id,name FROM deleted_symbols")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?;
    assert_eq!(
        rewritten,
        [before
            .iter()
            .find(|(_, name)| name == "target")
            .unwrap()
            .clone()]
    );
    let clean = Connection::open_in_memory()?;
    assert_eq!(
        index.snapshot_ndjson()?,
        CodeIndex::new(&clean, project).snapshot_ndjson()?
    );
    Ok(())
}

#[test]
fn exact_clone_targets_keep_their_order_after_a_file_is_reinserted() -> Result<()> {
    let source = "pub fn twin() { let _ = 42; }\n";
    let (tmp, db) = project(&[("a.rs", source), ("b.rs", source), ("c.rs", source)])?;
    let root = tmp.path().canonicalize()?;
    let project = root.to_str().unwrap();
    let index = CodeIndex::new(&db, project);
    index.refresh()?;
    let clone_pairs = || -> Result<Vec<(String, String)>> {
        Ok(db
            .prepare(
                "SELECT a.stable_id,b.stable_id FROM code_rel r
                 JOIN code_symbol a ON a.id=r.src JOIN code_symbol b ON b.id=r.target
                 WHERE r.kind='SIMILAR_TO' AND r.resolution='body_hash' ORDER BY 1,2",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let before = clone_pairs()?;
    assert_eq!(before.len(), 3);
    fs::write(
        root.join("a.rs"),
        format!("{source}pub fn distinct() {{ let _ = 145; }}\n"),
    )?;
    index.refresh()?;
    assert_eq!(clone_pairs()?, before);
    let clean = Connection::open_in_memory()?;
    assert_eq!(
        index.snapshot_ndjson()?,
        CodeIndex::new(&clean, project).snapshot_ndjson()?
    );
    Ok(())
}

#[test]
fn duplicate_symbol_body_edit_stays_on_the_incremental_relink_path() -> Result<()> {
    let (tmp, db) = project(&[(
        "dup.rs",
        "fn twin() {\n    1;\n}\nfn twin() {\n    2;\n}\nfn other() {\n    3;\n}\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let full = index.refresh()?;
    fs::write(
        root.join("dup.rs"),
        "fn twin() {\n    1;\n}\nfn twin() {\n    4;\n}\nfn other() {\n    3;\n}\n",
    )?;
    let incremental = index.refresh()?;
    assert_eq!(incremental.parsed, 1, "{incremental:?}");
    assert!(incremental.incremental);
    assert!(
        incremental.relinked_calls <= full.linked_calls,
        "duplicate IDs forced a wider relink: {incremental:?} vs {full:?}"
    );
    let twin = index.def("twin", Some("dup.rs"))?;
    assert_eq!(twin.definitions.len(), 2, "{twin:?}");
    assert!(twin.definitions.iter().any(|d| d.id.ends_with("#2")));
    Ok(())
}

#[test]
fn health_reports_an_unindexed_eligible_source_file() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn indexed() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let before = index.health()?;
    assert_eq!(before.unindexed_files, 0);
    assert_eq!(before.source_files, before.indexed_files);
    fs::write(root.join("extra.rs"), "fn extra() {\n    2;\n}\n")?;
    git(&root, &["add", "extra.rs"]);
    let health = index.health()?;
    assert_eq!(health.source_files, before.source_files + 1);
    assert_eq!(health.indexed_files, before.indexed_files);
    assert_eq!(health.unindexed_files, 1);
    assert!(health.flagged_files >= 1);
    assert_eq!(health.status, "degraded");
    assert!(
        health
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "W_INDEX_MISSING" && diagnostic.path == "extra.rs")
    );
    Ok(())
}

#[test]
fn ts_and_tsx_with_the_same_bytes_keep_separate_parses() -> Result<()> {
    let src = "function view() { return <div>hi</div>; }\n";
    let tsx = memora_code::RevisionGraph::from_sources("tsx", &[("view.tsx", src)])?;
    assert!(
        tsx.symbols.iter().any(|s| s.name == "view"),
        "{:?}",
        tsx.symbols
    );
    let ts = memora_code::RevisionGraph::from_sources("ts", &[("view.ts", src)]);
    assert!(
        ts.as_ref()
            .map(|graph| graph.symbols.iter().all(|s| s.name != "view"))
            .unwrap_or(true),
        "tsx parse was reused for .ts: {ts:?}"
    );
    Ok(())
}

#[test]
fn committed_stream_profiles_have_consistent_counts_and_propagate_write_errors() -> Result<()> {
    use memora_code::IndexProfile;
    use serde_json::Value;
    let (tmp, db) = project(&[
        (
            "a.py",
            "class Outer:\n    def f(self):\n        print('hello')\n",
        ),
        ("b.py", "import a\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    for profile in [
        IndexProfile::Full,
        IndexProfile::Fast,
        IndexProfile::SyntaxOnly,
    ] {
        let mut output = Vec::new();
        index.write_revision_ndjson("HEAD", profile, &mut output)?;
        let text = String::from_utf8(output)?;
        assert_eq!(
            text,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?
        );
        let records = text
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        assert_eq!(records[0]["record_type"], "header");
        let summary = records.last().unwrap();
        assert_eq!(summary["record_type"], "summary");
        let mut counts = serde_json::Map::new();
        for edge in records.iter().filter(|v| v["record_type"] == "relation") {
            let kind = edge["type"].as_str().unwrap();
            assert!(profile.relation_set().contains(&kind));
            assert_eq!(
                edge.get("provenance").is_none(),
                profile == IndexProfile::Fast
            );
            let count = counts.entry(kind).or_insert(Value::from(0));
            *count = Value::from(count.as_u64().unwrap() + 1);
        }
        assert!(counts.contains_key("CONTAINS"));
        assert_eq!(records[0]["relation_counts"], Value::Object(counts));
        assert_eq!(records[0]["relation_counts"], summary["relations"]);
    }
    let mut short = [0u8; 256];
    assert!(
        index
            .write_revision_ndjson("HEAD", IndexProfile::Full, &mut short[..])
            .is_err()
    );
    assert!(short.starts_with(b"{"));
    Ok(())
}

#[test]
fn diff_cache_survives_same_tree_commits_and_rebuilds_corruption() -> Result<()> {
    let (tmp, db) = project(&[
        ("api.py", "def target():\n    return 1\n"),
        (
            "caller.py",
            "from api import target\ndef caller():\n    target(); target()\n",
        ),
        (".graphignore", "api.py\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let base = repo.resolve("HEAD")?;
    fs::write(root.join("api.py"), "def target():\n    return 2\n")?;
    git(&root, &["commit", "-qam", "change"]);
    // The graph export excludes api.py. Diff still sees tracked sources.
    CodeIndex::new(&db, root.to_str().unwrap()).load_revision("HEAD")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let diff = || index.diff_change(&base, "HEAD");
    let original = diff()?;
    assert_eq!(original.files[0].changes[0].dependents_count, 2);
    db.execute_batch("DROP TABLE IF EXISTS code_rev_parse")?;
    git(&root, &["commit", "--allow-empty", "-qm", "same tree"]);
    let warm = diff()?;
    assert_ne!(original.head, warm.head);
    assert_eq!(warm.head, repo.resolve("HEAD")?);
    assert_eq!(
        serde_json::to_value(original.files)?,
        serde_json::to_value(&warm.files)?
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='code_rev_parse'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    db.execute_batch(
        "UPDATE code_revision_graph SET checksum=zeroblob(32); PRAGMA query_only=ON;",
    )?;
    assert_eq!(serde_json::to_value(diff()?)?, serde_json::to_value(warm)?);
    Ok(())
}
