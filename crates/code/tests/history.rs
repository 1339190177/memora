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

fn commit(root: &std::path::Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

#[test]
fn symbol_history_tracks_semantic_evolution() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    fs::write(root.join("lib.rs"), "fn keep() {\n    1;\n}\n")?;
    commit(&root, "seed");
    fs::write(
        root.join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel() {\n    2;\n}\n",
    )?;
    commit(&root, "add travel");
    fs::write(
        root.join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel() {\n    3;\n}\n",
    )?;
    commit(&root, "body");
    fs::write(
        root.join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel(x: i32) {\n    x;\n}\n",
    )?;
    commit(&root, "signature");
    fs::write(
        root.join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn journey(x: i32) {\n    x;\n}\n",
    )?;
    commit(&root, "rename");
    fs::write(root.join("lib.rs"), "fn keep() {\n    1;\n}\n")?;
    fs::write(root.join("other.rs"), "fn journey(x: i32) {\n    x;\n}\n")?;
    commit(&root, "move");
    fs::write(root.join("other.rs"), "fn leftover() {}\n")?;
    commit(&root, "remove");

    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap();
    let index = CodeIndex::new(&db, project);
    index.refresh()?;
    let history = index.symbol_history("travel")?;
    let kinds: Vec<_> = history.events.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"added"), "{history:?}");
    assert!(
        kinds.contains(&"body_changed") || kinds.contains(&"signature_changed"),
        "{history:?}"
    );
    let renamed = index.symbol_history("journey")?;
    let renamed_kinds: Vec<_> = renamed.events.iter().map(|e| e.kind.as_str()).collect();
    assert!(renamed_kinds.contains(&"added"), "{renamed:?}");
    assert!(renamed_kinds.contains(&"renamed"), "{renamed:?}");
    assert_eq!(
        renamed
            .events
            .iter()
            .filter(|event| event.kind == "renamed")
            .count(),
        1,
        "{renamed:?}"
    );
    assert!(history.tip.is_some());
    assert!(history.floor.is_some());

    fs::write(root.join("lib.rs"), "fn keep() {\n    9;\n}\n")?;
    commit(&root, "later");
    let again = index.symbol_history("keep")?;
    assert!(again.events.len() >= history.events.len() || !again.events.is_empty());

    git(&root, &["reset", "--hard", "HEAD~1"]);
    let rebuilt = index.symbol_history("keep")?;
    let head = String::from_utf8(
        Command::new("git")
            .current_dir(&root)
            .args(["rev-parse", "HEAD"])
            .output()?
            .stdout,
    )?;
    assert_eq!(rebuilt.tip.as_deref(), Some(head.trim()));
    assert!(
        rebuilt.events.iter().all(
            |event| event.commit != again.tip.clone().unwrap_or_default()
                || rebuilt.tip.as_deref() == Some(event.commit.as_str())
        ),
        "{rebuilt:?}"
    );
    Ok(())
}
