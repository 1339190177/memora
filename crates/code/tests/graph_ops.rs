use anyhow::Result;
use memora_code::{CodeIndex, GitRepo};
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
