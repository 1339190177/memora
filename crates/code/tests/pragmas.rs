use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, process::Command};

fn git(root: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn project() -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    fs::write(root.join("lib.rs"), "fn keep() {}\n")?;
    git(&root, &["add", "lib.rs"]);
    git(
        &root,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "init"],
    );
    Ok((tmp, root))
}

fn pragma_i64(db: &Connection, name: &str) -> Result<i64> {
    Ok(db.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))?)
}

fn pragma_text(db: &Connection, name: &str) -> Result<String> {
    Ok(db.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))?)
}

#[test]
fn refresh_restores_pragmas_and_keeps_rollback_journal_durability() -> Result<()> {
    let (_tmp, root) = project()?;
    let db = Connection::open(root.join("index.sqlite"))?;
    db.pragma_update(None, "journal_mode", "DELETE")?;
    db.pragma_update(None, "synchronous", "FULL")?;
    db.pragma_update(None, "temp_store", "FILE")?;
    db.pragma_update(None, "cache_size", -2000)?;
    let before = (
        pragma_text(&db, "journal_mode")?,
        pragma_i64(&db, "synchronous")?,
        pragma_i64(&db, "temp_store")?,
        pragma_i64(&db, "cache_size")?,
    );
    assert_eq!(before.0, "delete");
    CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    assert_eq!(pragma_text(&db, "journal_mode")?, before.0);
    assert_eq!(pragma_i64(&db, "synchronous")?, before.1);
    assert_eq!(pragma_i64(&db, "temp_store")?, before.2);
    assert_eq!(pragma_i64(&db, "cache_size")?, before.3);

    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "FULL")?;
    let wal_sync = pragma_i64(&db, "synchronous")?;
    CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    assert_eq!(pragma_text(&db, "journal_mode")?, "wal");
    assert_eq!(pragma_i64(&db, "synchronous")?, wal_sync);
    Ok(())
}
