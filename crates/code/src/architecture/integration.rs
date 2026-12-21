use super::{ArchitectureOptions, PathQuery};
use crate::{CodeIndex, GitRepo};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use std::{fs, path::Path, process::Command};

fn git(root: &Path, arguments: &[&str]) -> Result<()> {
    let result = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(arguments)
        .output()?;
    ensure!(
        result.status.success(),
        "git {:?}: {}",
        arguments,
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, text)?;
    Ok(())
}

fn commit(root: &Path, subject: &str) -> Result<String> {
    git(root, &["add", "."])?;
    git(root, &["commit", "-qm", subject])?;
    GitRepo::open(root.to_str().unwrap())?.resolve("HEAD")
}

#[test]
fn committed_architecture_reuses_topology_and_stabilizes_communities() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    git(&root, &["init", "-q"])?;
    write(&root, "core/api.py", "def target():\n    return 1\n")?;
    write(&root, "core/duplicate.py", "def target():\n    return 99\n")?;
    write(
        &root,
        "client/wire.py",
        "from core.api import target\ndef caller():\n    return target()\ndef possible(x):\n    return x.target()\n",
    )?;
    write(
        &root,
        "tests/check.py",
        "from client.wire import caller\ndef test_check():\n    return caller()\n",
    )?;
    write(
        &root,
        "isolated/thing.py",
        "def other():\n    return True\n",
    )?;
    let base = commit(&root, "base")?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let options = ArchitectureOptions::default();

    let first = index.architecture_revision(&base, options)?;
    assert_eq!(first.cache_status, "computed");
    let second = index.architecture_revision(&base, options)?;
    assert_eq!(second.cache_status, "hit");
    assert_eq!(first.analysis, second.analysis);
    assert!(first.markdown(false).contains("Architecture"));
    assert_eq!(
        first.wiki_pages().len(),
        first.analysis.communities.len() + 1
    );

    let path = index.path_revision(
        &base,
        PathQuery {
            from: "test_check",
            from_file: None,
            to: "target",
            to_file: Some("core/api.py"),
            relation: "CALLS",
            directed: true,
            max_hops: 4,
        },
    )?;
    assert_eq!(path.status, "found");
    assert_eq!(
        path.nodes
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["test_check", "caller", "target"]
    );
    assert_eq!(path.edges.len(), 2);
    let warm_path = index.path_revision(
        &base,
        PathQuery {
            from: "test_check",
            from_file: None,
            to: "target",
            to_file: Some("core/api.py"),
            relation: "CALLS",
            directed: true,
            max_hops: 4,
        },
    )?;
    assert_eq!(
        serde_json::to_value(&warm_path)?,
        serde_json::to_value(&path)?
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM code_revision_nav", [], |row| row
            .get::<_, i64>(0))?,
        1
    );

    assert!(path.edges.iter().all(|edge| edge.line > 0));
    let ambiguous = index.path_revision(
        &base,
        PathQuery {
            from: "caller",
            from_file: None,
            to: "target",
            to_file: None,
            relation: "CALLS",
            directed: true,
            max_hops: 4,
        },
    )?;
    assert_eq!(ambiguous.status, "ambiguous_endpoint");
    let reverse = index.path_revision(
        &base,
        PathQuery {
            from: "target",
            from_file: Some("core/api.py"),
            to: "caller",
            to_file: None,
            relation: "CALLS",
            directed: true,
            max_hops: 4,
        },
    )?;
    assert_eq!(reverse.status, "no_path_within_hops");
    assert_eq!(
        index
            .outline_revision(&base, "client/wire.py")?
            .symbols
            .len(),
        2
    );
    let coverage = index.callers_revision(&base, "target", Some("core/api.py"), 50)?;
    assert!(coverage.resolved_count >= 1);
    assert!(coverage.unresolved_name_count >= 1);
    assert!(
        coverage
            .possible
            .iter()
            .any(|site| site.caller.name == "possible")
    );
    let cold_db = Connection::open_in_memory()?;
    let cold_index = CodeIndex::new(&cold_db, root.to_str().unwrap());
    let cold_coverage = cold_index.callers_revision(&base, "target", Some("core/api.py"), 50)?;
    assert_eq!(
        serde_json::to_value(&coverage)?,
        serde_json::to_value(&cold_coverage)?
    );
    assert!(
        coverage
            .possible
            .iter()
            .all(|site| site.caller.name != "caller")
    );

    write(&root, "core/api.py", "def target():\n    return 2\n")?;
    let left = commit(&root, "body only")?;
    let body = index.architecture_revision(&left, options)?;
    assert_eq!(body.cache_status, "topology_reused");
    assert_eq!(body.topology_hash, first.topology_hash);
    assert_eq!(body.analysis, first.analysis);
    assert_eq!(body.previous_revision.as_deref(), Some(base.as_str()));

    write(
        &root,
        "tools/tool.py",
        "from core.api import target\ndef use_tool():\n    return target()\n",
    )?;
    let changed = commit(&root, "new directory dependency")?;
    let updated = index.architecture_revision(&changed, options)?;
    assert_eq!(updated.cache_status, "repartitioned");
    assert_ne!(updated.topology_hash, first.topology_hash);
    assert!(updated.modules.contains(&"tools".into()));
    let fresh_db = Connection::open_in_memory()?;
    let fresh = CodeIndex::new(&fresh_db, root.to_str().unwrap())
        .architecture_revision(&changed, options)?;
    assert_eq!(updated.analysis.community_of, fresh.analysis.community_of);
    let isolate_id = |report: &super::ArchitectureReport| {
        let node = report
            .modules
            .iter()
            .position(|module| module == "isolated")
            .unwrap();
        report.analysis.communities[report.analysis.community_of[node]]
            .id
            .clone()
    };
    assert_eq!(isolate_id(&first), isolate_id(&updated));

    let modified_options = ArchitectureOptions {
        ambiguous_scale: 0.0,
        exclude_hubs_percentile: Some(95.0),
        ..options
    };
    let alternative = index.architecture_revision(&changed, modified_options)?;
    assert_eq!(alternative.cache_status, "computed");
    assert_ne!(alternative.topology_hash, updated.topology_hash);

    // Distinct PR heads sharing one immutable base.
    git(&root, &["checkout", "--detach", &base])?;
    write(&root, "core/api.py", "def target():\n    return 3\n")?;
    let right = commit(&root, "other change")?;
    let overlap = index.architecture_change_overlap(&base, &[left.clone(), right])?;
    let pair = &overlap.overlaps[0];
    assert_eq!(pair.shared_files, ["core/api.py"]);
    assert!(!pair.shared_symbols.is_empty());
    assert!(!pair.shared_communities.is_empty());
    assert!(!pair.shared_dependents.is_empty());

    db.execute(
        "UPDATE code_architecture_cache SET partition='bad' WHERE revision=?",
        [&base],
    )?;
    let repaired = index.architecture_revision(&base, options)?;
    assert_eq!(repaired.cache_status, "computed");
    assert_eq!(repaired.analysis, first.analysis);
    Ok(())
}

#[test]
fn cached_type_path_preserves_relation_site_evidence() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    git(&root, &["init", "-q"])?;
    write(
        &root,
        "lib.rs",
        "struct Model;\nfn consume(model: Model) {}\n",
    )?;
    let revision = commit(&root, "types")?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let query = || PathQuery {
        from: "consume",
        from_file: None,
        to: "Model",
        to_file: None,
        relation: "PARAM_TYPE",
        directed: true,
        max_hops: 1,
    };
    let cold = index.path_revision(&revision, query())?;
    assert_eq!(cold.status, "found");
    assert_eq!(cold.edges[0].call_name, "Model");
    let warm = index.path_revision(&revision, query())?;
    assert_eq!(serde_json::to_value(&cold)?, serde_json::to_value(&warm)?);
    Ok(())
}
