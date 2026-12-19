use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, process::Command};

#[test]
fn linked_documents_survive_donor_changes_until_last_projection_is_deleted() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("main");
    let linked = home.join("linked");
    fs::create_dir(&root)?;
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
    let source = "fn sharedIdentifier() { let payload = \"rareNeedleTerm\"; }";
    fs::write(root.join("a.rs"), source)?;
    git(&["add", "a.rs"]);
    git(&[
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.org",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "start",
    ]);
    git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    let db = Connection::open_in_memory()?;
    let a = CodeIndex::new(&db, root.to_str().unwrap());
    let b = CodeIndex::new(&db, linked.to_str().unwrap());
    let check = |expected: i64| -> Result<()> {
        for table in ["code_terms", "code_names3", "code_passages"] {
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, expected, "{table}");
        }
        Ok(())
    };
    a.refresh()?;
    assert_eq!(b.refresh()?.blob_hits, 1);
    check(1)?;
    fs::write(root.join("a.rs"), "fn unrelated() {}")?;
    a.refresh()?;
    check(2)?;
    for q in ["aredIdent", "rareNeedleTerm"] {
        assert_eq!(
            b.search(q, 8, false, &[])?.hits[0].location.name,
            "sharedIdentifier"
        );
        assert!(a.search(q, 8, false, &[])?.hits.is_empty());
    }
    fs::write(root.join("a.rs"), source)?;
    a.refresh()?;
    check(1)?;
    fs::rename(linked.join("a.rs"), linked.join("new.rs"))?;
    git(&["-C", linked.to_str().unwrap(), "add", "-A"]);
    b.refresh()?;
    check(2)?;
    assert_eq!(
        b.search("rareNeedleTerm", 8, false, &[])?.hits[0]
            .location
            .path,
        "new.rs"
    );
    fs::write(root.join(".gitignore"), "a.rs\n")?;
    a.refresh()?;
    check(1)?;
    fs::write(linked.join(".gitignore"), "new.rs\n")?;
    b.refresh()?;
    check(0)
}
