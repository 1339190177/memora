use anyhow::Result;
use memora_code::{CodeIndex, DriftKind, LocusRef, detect_drift};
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

fn repo(src: &str) -> Result<(tempfile::TempDir, Connection, String)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), src)?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", "lib.rs"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    Ok((tmp, db, project))
}

fn locus(project: &str, db: &Connection, name: &str) -> Result<LocusRef> {
    let row: (String, String, String, String, String) = db.query_row(
        "SELECT f.path,s.stable_id,s.qualified,s.body_hash,s.signature
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND (s.name=? OR s.qualified=?) LIMIT 1",
        rusqlite::params![project, name, name],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let digest: String = db.query_row(
        "SELECT digest FROM code_file WHERE project=? AND path=?",
        rusqlite::params![project, row.0],
        |r| r.get(0),
    )?;
    Ok(LocusRef {
        path: row.0,
        stable_id: row.1,
        symbol_name: row.2,
        body_hash: row.3,
        file_digest: digest,
        signature: row.4,
    })
}

#[test]
fn drift_states_are_distinguished() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\nfn travel() {\n    2;\n}\n")?;
    let current = locus(&project, &db, "keep")?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current
    );
    let nameless = LocusRef {
        path: current.path.clone(),
        stable_id: String::new(),
        symbol_name: "keep".into(),
        body_hash: String::new(),
        file_digest: String::new(),
        signature: String::new(),
    };
    assert_eq!(
        detect_drift(&db, &project, &nameless)?.kind,
        DriftKind::Current
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1; // still keep\n}\nfn travel() {\n    2;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "comment-only edits must not stale a symbol locus"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1;\n}\n\nfn travel() {\n    2;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "whitespace-only edits must not stale a symbol locus"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "unrelated function edits must not stale a symbol locus"
    );

    let body = locus(&project, &db, "travel")?;
    let mut stale_body = body.clone();
    stale_body.body_hash = "old-body".into();
    assert_eq!(
        detect_drift(&db, &project, &stale_body)?.kind,
        DriftKind::BodyChanged
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep(x: i32) {\n    x;\n}\nfn travel() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    let mut stale_sig = locus(&project, &db, "keep")?;
    stale_sig.signature = "fn keep()".into();
    assert_eq!(
        detect_drift(&db, &project, &stale_sig)?.kind,
        DriftKind::SignatureChanged
    );

    let before_rename = locus(&project, &db, "travel")?;
    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep(x: i32) {\n    x;\n}\nfn journey() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    let renamed = detect_drift(&db, &project, &before_rename)?;
    assert_eq!(renamed.kind, DriftKind::SymbolRenamed, "{renamed:?}");

    fs::write(tmp.path().join("lib.rs"), "fn keep(x: i32) {\n    x;\n}\n")?;
    fs::write(tmp.path().join("other.rs"), "fn journey() {\n    3;\n}\n")?;
    git(tmp.path(), &["add", "other.rs"]);
    CodeIndex::new(&db, &project).refresh()?;
    let mut moved = before_rename.clone();
    moved.symbol_name = "journey".into();
    moved.body_hash = locus(&project, &db, "journey")?.body_hash;
    let moved_hint = detect_drift(&db, &project, &moved)?;
    assert_eq!(moved_hint.kind, DriftKind::SymbolMoved, "{moved_hint:?}");

    fs::write(tmp.path().join("blob.rs"), [0xff, 0xfe, b'\n'])?;
    git(tmp.path(), &["add", "blob.rs"]);
    let binary = detect_drift(
        &db,
        &project,
        &LocusRef {
            path: "blob.rs".into(),
            stable_id: String::new(),
            symbol_name: String::new(),
            body_hash: String::new(),
            file_digest: String::new(),
            signature: String::new(),
        },
    )?;
    assert_ne!(binary.kind, DriftKind::FileMissing, "{binary:?}");

    fs::remove_file(tmp.path().join("lib.rs"))?;
    git(tmp.path(), &["add", "-A"]);
    CodeIndex::new(&db, &project).refresh()?;
    let missing = detect_drift(&db, &project, &current)?;
    assert_eq!(missing.kind, DriftKind::FileMissing);

    let deleted = detect_drift(
        &db,
        &project,
        &LocusRef {
            path: "other.rs".into(),
            stable_id: "compound-v1:other.rs:function:gone".into(),
            symbol_name: "gone".into(),
            body_hash: "nope".into(),
            file_digest: String::new(),
            signature: String::new(),
        },
    )?;
    assert_eq!(deleted.kind, DriftKind::SymbolDeleted);
    Ok(())
}

#[test]
fn legacy_raw_body_hash_stays_current_until_the_symbol_changes() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\n")?;
    let mut stored = locus(&project, &db, "keep")?;
    let src = fs::read_to_string(tmp.path().join("lib.rs"))?;
    stored.body_hash = memora_code::legacy_body_hashes(std::path::Path::new("lib.rs"), &src)?
        .into_iter()
        .find(|(name, _, _)| name == "keep")
        .map(|(_, _, hash)| hash)
        .expect("legacy hash");
    assert!(
        !stored.body_hash.starts_with("ast1:"),
        "{}",
        stored.body_hash
    );
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::Current
    );

    fs::write(tmp.path().join("lib.rs"), "fn keep() {\n    2;\n}\n")?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}

#[test]
fn python_block_move_changes_the_normalized_hash() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("app.py"),
        "def keep(x):\n    return 2\n    if x:\n        pass\n",
    )?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", "app.py"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    let stored = locus(&project, &db, "keep")?;
    fs::write(
        root.join("app.py"),
        "def keep(x):\n    if x:\n        return 2\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}

#[test]
fn deleting_the_last_symbol_is_stale_not_unverifiable() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\n")?;
    let stored = locus(&project, &db, "keep")?;
    fs::write(tmp.path().join("lib.rs"), "// gone\n")?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::SymbolDeleted
    );
    Ok(())
}

#[test]
fn signature_only_anchor_still_uses_file_digest() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\n")?;
    let mut stored = locus(&project, &db, "keep")?;
    stored.body_hash.clear();
    fs::write(tmp.path().join("lib.rs"), "fn keep() {\n    2;\n}\n")?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}
