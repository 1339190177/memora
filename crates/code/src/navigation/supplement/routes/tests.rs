use super::*;
use std::{fs, process::Command};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Memora",
                "-c",
                "user.email=test@example.org",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null"
            ])
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn cochanges_ignore_head_and_repository_creation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for (i, other) in ["initial.rs", "prior file.rs", "current.rs"]
        .into_iter()
        .enumerate()
    {
        fs::write(root.join("seed.rs"), i.to_string())?;
        fs::write(root.join(other), "fn sample() {}")?;
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "revision"]);
    }
    let db = rusqlite::Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let mut found = Paths::new();
    history(&index, &["seed.rs"], &mut found);
    assert_eq!(found.len(), 2);
    assert_eq!(found["prior file.rs"].changes, 1);
    Ok(())
}

#[test]
fn directed_walk_rejects_a_stale_bridge_and_does_not_turn_around() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let allowed: HashSet<String> = ["a.py", "b.py", "c.py", "other.py"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    for f in &allowed {
        fs::write(root.join(f), "def example(): pass\n")?;
    }
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for (a, b) in [("a.py", "b.py"), ("b.py", "c.py"), ("other.py", "b.py")] {
        db.execute("INSERT INTO code_import(file,local,module,original,line,target)
         SELECT a.id,'example','module','example',1,b.id FROM code_file a,code_file b WHERE a.path=?1 AND b.path=?2",params![a,b])?;
    }
    let mut found = Paths::new();
    walk(&index, &["a.py"], &allowed, false, &mut found)?;
    assert_eq!(found["c.py"].indirect, 1);
    assert!(!found.contains_key("other.py"));
    let mut reverse = Paths::new();
    walk(&index, &["c.py"], &allowed, true, &mut reverse)?;
    assert_eq!(reverse["a.py"].indirect, 1);
    assert_eq!(reverse["other.py"].indirect, 1);
    fs::write(root.join("b.py"), "def changed(): pass\n")?;
    let mut stale = Paths::new();
    walk(&index, &["a.py"], &allowed, false, &mut stale)?;
    assert!(!stale.contains_key("c.py"));
    Ok(())
}

#[test]
fn only_fill_missing_roles() {
    let allowed = [
        "Widget.js",
        "Widget.d.ts",
        "Widget.test.js",
        "config.py",
        "settings.py",
        "Other.test.js",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let mut found = Paths::new();
    roles("补充配置与测试", &["Widget.js"], &allowed, &mut found);
    assert_eq!(found["Widget.d.ts"].role, Some("declaration"));
    assert_eq!(found["Widget.test.js"].role, Some("test"));
    assert_eq!(found["config.py"].role, Some("config"));
    assert_eq!(found.len(), 3);
    found.clear();
    roles(
        "find implementation",
        &["Widget.d.ts"],
        &allowed,
        &mut found,
    );
    assert_eq!(found["Widget.js"].role, Some("implementation"));
    assert_eq!(found.len(), 1);
}

#[test]
fn configuration_evidence_follows_explicit_paths_across_layouts() {
    let allowed = [
        "package.json",
        "deploy/palette.yaml",
        "deploy/Widget.yaml",
        "Widget.ts",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for seed in ["packages/ui/Widget.ts", "lib/Widget.rs"] {
        let mut found = Paths::new();
        roles("fix #42 on version 1.2.3", &[seed], &allowed, &mut found);
        assert!(!found.contains_key("deploy/Widget.yaml"));
        assert!(!found.contains_key("package.json"));
        roles(
            "look in ./deploy/palette.yaml.",
            &[seed],
            &allowed,
            &mut found,
        );
        assert_eq!(found["deploy/palette.yaml"].role, Some("config"));
        assert!(!found.contains_key("package.json"));
    }
}
