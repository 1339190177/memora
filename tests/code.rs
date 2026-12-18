#![cfg(feature = "code")]
use anyhow::Result;
use memora::Center;
use serde_json::json;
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
fn working_tree_changes_and_deleted_files_are_not_returned() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let search = |q| index.search(q, 5, false, &[]);
    assert!(search("assemble").is_err());
    fs::write(
        root.join("logic.rs"),
        "struct Builder;\nimpl Builder {\n fn assemble(&self) {\n    sort_items();\n }\n}\nfn sort_items(){}\n",
    )?;
    fs::write(root.join("not-tracked.rs"), "fn private_word(){}")?;
    git(&root, &["add", "logic.rs"]);
    let report = index.refresh()?;
    assert_eq!((report.updated, report.symbols), (1, 3));
    assert_eq!(index.refresh()?.reused, 1);
    let hit = &search("Builder::assemble")?.hits[0];
    assert_eq!(
        (
            hit.location.name.as_str(),
            hit.location.start,
            hit.location.end
        ),
        ("Builder::assemble", 3, 5)
    );
    assert_eq!(hit.calls, ["sort_items"]);
    assert_eq!(
        search("sort_items")?.hits[0].callers[0].name,
        "Builder::assemble"
    );
    assert!(search("private_word")?.hits.is_empty());
    fs::write(root.join("logic.rs"), "fn rewritten(){}")?;
    let old = search("assemble")?;
    assert_eq!(old.stale, ["logic.rs"]);
    assert!(old.hits.is_empty());
    assert_eq!(index.refresh()?.updated, 1);
    assert!(search("sort_items")?.hits.is_empty());
    assert_eq!(search("rewritten")?.hits.len(), 1);
    fs::remove_file(root.join("logic.rs"))?;
    assert!(search("rewritten")?.hits.is_empty());
    assert_eq!(index.refresh()?.removed, 1);
    Ok(())
}

#[test]
fn grammar_scopes_and_project_boundaries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut projects = vec![];
    for folder in ["left", "right"] {
        let root = tmp.path().join(folder);
        fs::create_dir(&root)?;
        git(&root, &["init", "-q"]);
        fs::write(
            root.join("a.tsx"),
            "export const badgeView = () => <span/>;",
        )?;
        fs::write(root.join("b.ts"), "interface Plan { execute(): void; }")?;
        fs::write(
            root.join("app.mjs"),
            "class View { draw(){ badgeView(); } }",
        )?;
        fs::write(
            root.join("main.py"),
            format!("class Client:\n def {folder}(self):\n  return 'api_key=shouldNeverAppear'\n"),
        )?;
        git(&root, &["add", "."]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("main.py"), root.join("escape.py"))?;
            git(&root, &["add", "escape.py"]);
        }
        let db = Center::open(tmp.path().join("db"), &root)?;
        let report = db.engine().code_index().refresh()?;
        assert_eq!(report.updated, 4);
        projects.push(db);
    }
    let engine = projects[0].engine();
    let index = engine.code_index();
    let search = |q| index.search(q, 5, false, &[]);
    assert_eq!(search("badgeView")?.hits[0].callers[0].name, "View::draw");
    assert_eq!(
        search("Plan::execute")?.hits[0].location.name,
        "Plan::execute"
    );
    assert!(search("right")?.hits.is_empty());
    assert!(
        !search("left")?.hits[0]
            .snippet
            .contains("shouldNeverAppear")
    );
    assert!(search("shouldNeverAppear")?.hits.is_empty());
    Ok(())
}

#[test]
fn history_can_locate_a_symbol_without_granting_recall() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/db.rs"), "fn first(){}\nfn second(){}")?;
    git(&root, &["add", "src"]);
    let dir = root.join(".codex/sessions");
    fs::create_dir_all(&dir)?;
    let file = dir.join("past.jsonl");
    let header = json!({"type":"session_meta","payload":{"cwd":root}});
    let message = json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":"### 日志清理\nsrc/db.rs:1\n### 事务回滚失败\n[db.rs:2](src/db.rs#L2) 这里处理事务回滚失败"}});
    fs::write(&file, format!("{header}\n{message}\n"))?;
    let mut db = Center::open(":memory:", &root)?;
    db.scan(&root, false, 1)?;
    db.engine().code_index().refresh()?;
    let q = "事务回滚失败";
    assert!(
        db.engine()
            .code(q, 3, false, false, 2)?
            .results
            .hits
            .is_empty()
    );
    let ctx = db.engine().code(q, 3, false, true, 2)?;
    assert_eq!(ctx.results.hits.len(), 1);
    let hit = &ctx.results.hits[0];
    assert_eq!(hit.location.name, "second");
    assert_eq!(hit.references.len(), 1);
    assert_eq!(hit.references[0].occurrence, ctx.history[0].occurrence);
    assert!(db.recall(q, 4096, 2)?.selected.is_empty());
    fs::remove_file(&file)?;
    db.scan(&root, false, 3)?;
    assert!(
        db.engine()
            .code(q, 3, false, true, 3)?
            .results
            .hits
            .is_empty()
    );
    Ok(())
}
