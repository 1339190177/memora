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
        last_line INTEGER NOT NULL,snippet TEXT NOT NULL,calls TEXT NOT NULL);
        CREATE TABLE code_rel(
            src INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
            kind TEXT NOT NULL, name TEXT NOT NULL, receiver TEXT NOT NULL DEFAULT '',
            line INTEGER NOT NULL, target INTEGER REFERENCES code_symbol ON DELETE SET NULL,
            resolution TEXT, confidence REAL, PRIMARY KEY(src,kind,name,receiver,line));")?;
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

#[test]
fn behavior_is_scoped_to_the_function_and_follows_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("access.ts");
    let original = "function check(user: User) {
        function nested() { if (user.suspended) throw new Denied('private'); }
        if (user.expired) throw new Expired('private');
        save(user);
    }";
    fs::write(&file, original)?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    let summary = || {
        db.query_row(
            "SELECT summary FROM code_symbol JOIN code_behavior ON symbol=id WHERE name='check'",
            [],
            |r| r.get::<_, String>(0),
        )
    };
    index.refresh()?;
    let initial = summary()?;
    db.execute("DELETE FROM code_blob_ref", [])?;
    db.execute("DELETE FROM code_behavior", [])?;
    assert_eq!(index.refresh()?.updated, 1);
    assert_eq!(summary()?, initial);
    assert_eq!(index.refresh()?.updated, 0);
    assert!(initial.contains("guard user expired"));
    assert!(initial.contains("throw Expired"));
    assert!(initial.contains("call save"));
    assert!(!initial.contains("suspended") && !initial.contains("private"));
    fs::write(&file, "function check(user: User) { notify(user); }")?;
    index.refresh()?;
    assert!(summary()?.ends_with(" call notify\n"));
    fs::write(&file, original)?;
    index.refresh()?;
    assert_eq!(summary()?, initial);
    Ok(())
}

#[test]
fn compact_fts_after_parser_upgrade_and_on_explicit_request() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for i in 0..40 {
        fs::write(
            root.join(format!("task{i}.rs")),
            format!("fn task_{i}() {{ validate_input(); }}"),
        )?;
    }
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    let segments = || {
        db.query_row(
            "SELECT (SELECT count(DISTINCT segid) FROM code_terms_idx),
                (SELECT count(DISTINCT segid) FROM code_passages_idx)",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
    };
    let hits = || -> Result<Vec<_>> {
        Ok(index
            .search("validate input", 12, false, &[])?
            .hits
            .into_iter()
            .map(|hit| (hit.location.path, hit.lexical_rank))
            .collect())
    };
    index.refresh()?;
    assert_eq!(segments()?, (1, 1));
    for i in 0..3 {
        fs::write(
            root.join(format!("task{i}.rs")),
            format!("fn task_{i}() {{ validate_input(); save(); }}"),
        )?;
        assert_eq!(index.refresh()?.updated, 1);
    }
    let fragmented = segments()?;
    assert!(fragmented.0 > 1 && fragmented.1 > 1);
    assert_eq!(index.refresh()?.updated, 0);
    assert_eq!(segments()?, fragmented);
    let expected = hits()?;
    assert!(!expected.is_empty());
    assert_eq!(index.refresh_and_optimize()?.updated, 0);
    assert_eq!(segments()?, (1, 1));
    assert_eq!(hits()?, expected);
    db.execute("UPDATE code_blob SET version=x'00'", [])?;
    assert_eq!(index.refresh()?.updated, 40);
    assert_eq!(segments()?, (1, 1));

    db.execute("UPDATE code_blob SET version=x'02'", [])?;
    let tree = memora_code::TrackedTree::read(root.to_str().unwrap())?;
    let mut checks = memora_code::FileChecks::default();
    assert_eq!(
        index
            .refresh_watched(&tree, Some(&mut checks), |_, _| Ok(()))?
            .updated,
        40
    );
    let watched = segments()?;
    assert!(watched.0 > 1 && watched.1 > 1);
    index.refresh_and_optimize()?;

    // A parser change in one project must not compact a shared database.
    db.execute(
        "INSERT INTO code_file(project,path,digest) VALUES('other','other.rs','v1')",
        [],
    )?;
    db.execute("UPDATE code_blob SET version=x'01'", [])?;
    assert_eq!(index.refresh()?.updated, 40);
    let shared = segments()?;
    assert!(shared.0 > 1 && shared.1 > 1);
    index.refresh_and_optimize()?;
    assert_eq!(segments()?, (1, 1));
    Ok(())
}

#[test]
fn function_fields_are_separate_and_follow_incremental_replacements() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("entry.py");
    let source = "def run(\n    cobalt: Amber,\n):\n    \"\"\"Lunar\n    eclipse.\"\"\"\n    quartz = bridge.forward(cobalt)\n    return quartz\n";
    fs::write(&file, source)?;
    fs::write(
        root.join("other.rs"),
        "/// Silent orchard\nfn walk() { harvest(); }\nfn hidden() { eclipsed(\"password=malachite\"); }",
    )?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let has = |query| {
        db.prepare("SELECT 1 FROM code_functions WHERE code_functions MATCH ?")?
            .exists([query])
    };
    for term in [
        "signature:amber",
        "implementation:quartz",
        "calls:forward",
        "documentation:eclipse",
        "documentation:orchard",
    ] {
        assert!(has(term)?, "{term}");
    }
    for term in [
        "implementation:amber",
        "signature:quartz",
        "calls:quartz",
        "implementation:eclipse",
        "implementation:orchard",
        "calls:eclipsed",
        "malachite",
    ] {
        assert!(!has(term)?, "{term}");
    }
    fs::write(
        &file,
        source
            .replace("forward", "reverse")
            .replace("Lunar", "Solar"),
    )?;
    assert!(
        index
            .search("lunar eclipse", 8, false, &[])?
            .hits
            .is_empty()
    );
    index.refresh()?;
    assert!(!has("calls:forward OR documentation:lunar")?);
    assert!(has("calls:reverse AND documentation:solar")?);
    assert_eq!(index.refresh()?.updated, 0);
    db.execute_batch(
        "DROP TRIGGER remove_function_fields; DROP TABLE code_functions;
        UPDATE code_blob SET version=zeroblob(32)",
    )?;
    assert!(
        !index
            .search("solar eclipse", 8, false, &[])?
            .hits
            .is_empty()
    );
    index.refresh()?;
    assert!(has("calls:reverse AND documentation:solar")?);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn zero_overlap_semantic_recall_and_encoder_failure() -> Result<()> {
    use memora_model::{DIM, MODEL, Unit};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let src = (0..20)
        .map(|i| format!("fn opaque{i}() {{}}\n"))
        .collect::<String>();
    fs::write(root.join("lib.rs"), src)?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_models(id INTEGER PRIMARY KEY, settings TEXT NOT NULL)",
    )?;
    let unit = |x: f32| {
        let mut v = vec![0.; DIM];
        v[0] = x;
        v[1] = (1. - x * x).sqrt();
        Unit::new(v)
    };
    db.execute("UPDATE code_chunk SET vector=CASE WHEN symbol=(SELECT id FROM code_symbol WHERE name='opaque17') THEN ? ELSE ? END, model=?",
               rusqlite::params![unit(0.24)?.bytes(),unit(0.1)?.bytes(),MODEL])?;
    let query = "丢弃过期条目";
    assert!(index.search(query, 1, false, &[])?.hits.is_empty());
    let encoder = |_: u16, _: &str| unit(1.);
    let result = index
        .with_query_encoder(&encoder)
        .search(query, 1, true, &[])?;
    assert!(result.semantic);
    assert_eq!(result.hits[0].location.name, "opaque17");
    let broken = |_: u16, _: &str| anyhow::bail!("offline");
    let offline = memora_code::CodeIndex::new(&db, root.to_str().unwrap())
        .with_query_encoder(&broken)
        .search(query, 1, true, &[])?;
    assert!(offline.offline && offline.hits.is_empty());
    Ok(())
}
