use anyhow::Result;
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
#[test]
fn graph_migrates_and_relinks_without_leaving_old_evidence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("api.rs"),
        "fn request(){ local(); remote(); } fn local(){}",
    )?;
    fs::write(root.join("other.rs"), "fn remote(){}")?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let project = root.to_str().unwrap();
    db.execute_batch("CREATE TABLE code_call(caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
        name TEXT NOT NULL,receiver TEXT NOT NULL,line INTEGER NOT NULL,
        target INTEGER REFERENCES code_symbol ON DELETE SET NULL,PRIMARY KEY(caller,name,receiver,line));
        CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
        name TEXT NOT NULL,qualified TEXT NOT NULL,kind TEXT NOT NULL,first_line INTEGER NOT NULL,
        last_line INTEGER NOT NULL,snippet TEXT NOT NULL,calls TEXT NOT NULL);")?;
    db.execute_batch(include_str!("../src/schema.sql"))?;
    db.execute(
        "INSERT INTO code_file VALUES(1,?,'api.rs','v3:old')",
        [project],
    )?;
    db.execute_batch(
        "INSERT INTO code_symbol VALUES(1,1,'old','old','function',1,1,'','[]');
        INSERT INTO code_call VALUES(1,'old','',1,1);",
    )?;
    let index = memora_code::CodeIndex::new(&db, project);
    assert!(index.search("request", 8, false, &[]).is_err());
    assert_eq!(index.refresh()?.updated, 2);
    assert_eq!(index.refresh()?.reused, 2);
    let result = index.search("request", 8, false, &[])?;
    let calls = &result.hits[0].callees;
    assert_eq!(calls[0].resolution.as_deref(), Some("local_scope"));
    assert_eq!(calls[1].resolution.as_deref(), Some("unique_name"));
    assert!(calls[0].confidence > calls[1].confidence);
    fs::write(root.join("other.rs"), "fn removed(){}")?;
    assert_eq!(index.refresh()?.reused, 1);
    assert!(db.prepare("SELECT 1 FROM code_call WHERE name='remote' AND target IS NULL AND resolution IS NULL AND confidence IS NULL")?.exists([])?);
    Ok(())
}
