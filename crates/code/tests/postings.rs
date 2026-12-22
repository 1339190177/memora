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
        for table in [
            "code_terms",
            "code_names3",
            "code_passages",
            "code_functions",
        ] {
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, expected, "{table}");
        }
        Ok(())
    };
    a.refresh()?;
    assert_eq!(b.refresh()?.blob_hits, 1);
    check(1)?;
    let indexed_text = |project: &std::path::Path| -> Result<(String, String)> {
        Ok(db.query_row(
            "SELECT t.body,p.body FROM code_file f JOIN code_symbol s ON s.file=f.id
             JOIN code_terms t ON t.rowid=coalesce(s.fts,s.id)
             JOIN code_chunk c ON c.symbol=s.id
             JOIN code_passages p ON p.rowid=coalesce(c.fts,c.id)
             WHERE f.project=? AND f.path='a.rs'",
            [project.to_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    };
    let shared_text = indexed_text(&linked)?;
    // A body edit must leave the donor's old text document available
    // to the linked checkout.
    fs::write(
        root.join("a.rs"),
        source.replace("rareNeedleTerm", "revisedPayloadTerm"),
    )?;
    a.refresh()?;
    check(2)?;
    assert!(
        !a.search("revisedPayloadTerm", 8, false, &[])?
            .hits
            .is_empty()
    );
    assert!(!b.search("rareNeedleTerm", 8, false, &[])?.hits.is_empty());
    assert_eq!(indexed_text(&linked)?, shared_text);
    assert_ne!(indexed_text(&root)?, shared_text);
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

#[test]
fn edit_reuses_unchanged_trigram_segments_and_collects_orphans() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let src = (0..200)
        .map(|i| format!("fn part{i}() {{ let s = \"bodyNeedle{i}\"; }}\n"))
        .collect::<String>();
    let path = root.join("many.rs");
    fs::write(&path, &src)?;
    for args in [["init", "-q"], ["add", "many.rs"]] {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success()
        );
    }
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    db.execute_batch("CREATE TEMP TABLE previous AS SELECT id,key FROM code_trigram")?;
    fs::write(&path, src.replace("bodyNeedle0", "updatedWord"))?;
    index.refresh()?;
    let reused: i64 = db.query_row(
        "SELECT count(*) FROM code_trigram JOIN previous USING(id,key)",
        [],
        |r| r.get(0),
    )?;
    assert!(reused >= 2);
    assert!(!db.prepare("SELECT 1 FROM code_trigram t WHERE NOT EXISTS(SELECT 1 FROM code_trigram_ref WHERE segment=t.id)")?.exists([])?);
    for (key, name) in [("odyNeedle199", "part199"), ("pdatedWor", "part0")] {
        assert!(
            index
                .search(&format!("\"{key}\""), 12, false, &[])?
                .hits
                .iter()
                .any(|hit| hit.location.name == name)
        );
    }
    Ok(())
}
