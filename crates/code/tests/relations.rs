use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, path::Path, process::Command};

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

fn count_kind(db: &Connection, kind: &str) -> i64 {
    db.query_row("SELECT count(*) FROM code_rel WHERE kind=?", [kind], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn rust_persists_type_impl_field_and_test_edges() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
pub struct FileChange { pub path: String }
pub struct RiskScore { pub score: u32 }
pub trait Scorer { fn score(&self) -> RiskScore; }
pub struct Engine { pub last: RiskScore }
impl Scorer for Engine {
    fn score(&self) -> RiskScore { self.last }
}
pub fn score_risk(change: &FileChange) -> RiskScore {
    let _ = change.path;
    RiskScore { score: 1 }
}
#[test]
fn test_score_risk() {
    let change = FileChange { path: "a".into() };
    let _ = score_risk(&change);
}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(count_kind(&db, "USES_TYPE") >= 2, "type uses missing");
    assert!(count_kind(&db, "IMPLEMENTS") >= 1, "impl edge missing");
    assert!(count_kind(&db, "READS_FIELD") >= 1, "field reads missing");
    assert!(count_kind(&db, "TESTS") >= 1, "test edges missing");

    let impact = index.impact("score_risk", None, 2)?;
    assert!(
        impact
            .type_uses
            .iter()
            .any(|n| n.symbol.name == "FileChange" || n.symbol.name == "RiskScore"),
        "{impact:?}"
    );
    let types = index.impact("FileChange", None, 1)?;
    assert!(
        types
            .type_consumers
            .iter()
            .any(|n| n.symbol.name == "score_risk"),
        "{types:?}"
    );
    let neighbors = index.graph_neighbors("score_risk", None, "ALL", "out", 1)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|n| n.relation == "USES_TYPE" || n.relation == "CALLS"),
        "{neighbors:?}"
    );
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("USES_TYPE"), "{snapshot}");
    assert!(snapshot.contains("relation_counts"), "{snapshot}");
    Ok(())
}

#[test]
fn neighbors_accept_every_persisted_relation() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "trait T {}\nstruct S;\nimpl T for S {}\nfn work(s: S) { let _ = s; }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    for relation in [
        "CALLS",
        "IMPORTS",
        "USES_TYPE",
        "IMPLEMENTS",
        "READS_FIELD",
        "TESTS",
        "ALL",
    ] {
        let result = index.graph_neighbors("S", None, relation, "both", 1)?;
        assert_eq!(result.definitions.len(), 1, "{relation}");
    }
    Ok(())
}
