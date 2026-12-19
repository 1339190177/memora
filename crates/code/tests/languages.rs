use anyhow::Result;
use memora_code::{CodeIndex, diff_sources};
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

fn assert_symbol(index: &CodeIndex<'_>, name: &str, path: &str) -> Result<()> {
    let def = index.def(name, Some(path))?;
    assert!(
        !def.definitions.is_empty(),
        "missing {name} in {path}: {def:?}"
    );
    Ok(())
}

#[test]
fn go_indexes_symbols_imports_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "util/util.go",
            "package util\n\ntype Item struct { Name string }\n\nfunc Work(item Item) string {\n\treturn item.Name\n}\n",
        ),
        (
            "app/app.go",
            "package app\n\nimport \"fmt\"\nimport \"example.com/proj/util\"\n\nfunc Run() string {\n\tfmt.Println(\"run\")\n\treturn util.Work(util.Item{Name: \"a\"})\n}\n\nfunc TestRun(t *testing.T) {\n\t_ = Run()\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "Work", "util/util.go")?;
    assert_symbol(&index, "Item", "util/util.go")?;
    assert_symbol(&index, "Run", "app/app.go")?;
    let work = index.impact("Work", Some("util/util.go"), 1)?;
    assert!(
        work.type_uses.iter().any(|n| n.symbol.name == "Item"),
        "{work:?}"
    );
    assert!(
        work.callers.iter().any(|n| n.symbol.name == "Run"),
        "{work:?}"
    );
    let item = index.impact("Item", Some("util/util.go"), 1)?;
    assert!(
        item.type_consumers.iter().any(|n| n.symbol.name == "Work"),
        "{item:?}"
    );
    let reads: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         WHERE r.kind='READS_FIELD' AND s.qualified='Work' AND r.name='Name'",
        [],
        |r| r.get(0),
    )?;
    assert!(reads >= 1, "Work should read Item.Name");
    let diff = diff_sources(
        &[("util/util.go", "package util\nfunc Work() {}\n")],
        &[(
            "util/util.go",
            "package util\nfunc Work() {}\nfunc Added() {}\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.kind == "added" && c.name == "Added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn java_indexes_symbols_imports_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/util/Item.java",
            "package util;\npublic class Item {\n  public String name;\n  public String work() { return name; }\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\nimport java.util.List;\nimport util.Item;\ninterface Worker { void run(); }\npublic class App implements Worker {\n  public void run() { Item item = new Item(); item.work(); }\n}\nclass AppTest {\n  @Test public void testRun() { new App().run(); }\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "Item", "src/util/Item.java")?;
    assert_symbol(&index, "work", "src/util/Item.java")?;
    assert_symbol(&index, "App", "src/app/App.java")?;
    let neighbors =
        index.graph_neighbors("Item", Some("src/util/Item.java"), "USES_TYPE", "in", 1)?;
    assert!(
        neighbors.neighbors.iter().any(|n| n.symbol.name == "run"),
        "{neighbors:?}"
    );
    let implements =
        index.graph_neighbors("App", Some("src/app/App.java"), "IMPLEMENTS", "out", 1)?;
    assert!(
        implements
            .neighbors
            .iter()
            .any(|n| n.symbol.name == "Worker" && n.relation == "IMPLEMENTS"),
        "{implements:?}"
    );
    let diff = diff_sources(
        &[("App.java", "class App { void run() {} }\n")],
        &[("App.java", "class App { void run() {} void added() {} }\n")],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "added" || c.name == "App::added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn kotlin_indexes_symbols_imports_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "util/Item.kt",
            "package util\nclass Item(val name: String) {\n  fun work(): String { return name }\n}\n",
        ),
        (
            "src/App.kt",
            "package app\nimport kotlin.collections.List\nimport util.Item\nclass App : Runnable {\n  override fun run() { val item = Item(\"a\"); item.work() }\n}\nfun TestRun() { App().run() }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "Item", "util/Item.kt")?;
    assert_symbol(&index, "work", "util/Item.kt")?;
    assert_symbol(&index, "App", "src/App.kt")?;
    let work = index.impact("work", Some("util/Item.kt"), 1)?;
    assert!(
        work.callers.iter().any(|n| n.symbol.name == "run"),
        "{work:?}"
    );
    let diff = diff_sources(
        &[("App.kt", "fun run() {}\n")],
        &[("App.kt", "fun run() {}\nfun added() {}\n")],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn c_indexes_symbols_includes_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "item.h",
            "struct Item { int score; };\nint work(struct Item item);\n",
        ),
        (
            "item.c",
            "#include <stdio.h>\n#include \"item.h\"\nint work(struct Item item) {\n  return item.score;\n}\n",
        ),
        (
            "app.c",
            "#include \"item.h\"\nint run(void) {\n  struct Item item;\n  item.score = 1;\n  return work(item);\n}\nint test_run(void) { return run(); }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "work", "item.c")?;
    assert_symbol(&index, "Item", "item.h")?;
    assert_symbol(&index, "run", "app.c")?;
    let impact = index.impact("work", Some("item.c"), 1)?;
    assert!(
        impact.callers.iter().any(|n| n.symbol.name == "run"),
        "{impact:?}"
    );
    let item = index.def("Item", Some("item.h"))?;
    assert_eq!(item.definitions.len(), 1, "{item:?}");
    let consumers = index.impact("Item", Some("item.h"), 1)?;
    assert!(
        consumers
            .type_consumers
            .iter()
            .any(|n| n.symbol.name == "work"),
        "{consumers:?}"
    );
    let diff = diff_sources(
        &[("item.c", "int work(void) { return 1; }\n")],
        &[(
            "item.c",
            "int work(void) { return 1; }\nint added(void) { return 2; }\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn cpp_indexes_symbols_includes_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        ("item.hpp", "struct Item { int score; int work(); };\n"),
        (
            "item.cpp",
            "#include <vector>\n#include \"item.hpp\"\nint Item::work() { return score; }\n",
        ),
        (
            "app.cpp",
            "#include \"item.hpp\"\nclass App : public Item {\n public:\n  int run() { return work(); }\n};\nint test_run() { App app; return app.run(); }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "Item", "item.hpp")?;
    assert_symbol(&index, "work", "item.cpp")?;
    assert_symbol(&index, "App", "app.cpp")?;
    let implements = index.graph_neighbors("Item", Some("item.hpp"), "IMPLEMENTS", "in", 1)?;
    assert!(
        implements.neighbors.iter().any(|n| n.symbol.name == "App"),
        "{implements:?}"
    );
    let diff = diff_sources(
        &[("item.cpp", "int work() { return 1; }\n")],
        &[(
            "item.cpp",
            "int work() { return 1; }\nint added() { return 2; }\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn external_imports_do_not_bind_same_name_local_files() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "app.go",
            "package app\nimport \"fmt\"\nfunc Run() { fmt.Println(\"x\") }\n",
        ),
        ("fmt.go", "package fmt\nfunc Println(s string) {}\n"),
        (
            "App.java",
            "import java.util.List;\nclass App { List items; }\n",
        ),
        ("MyList.java", "class MyList {}\n"),
        ("List.java", "class List {}\n"),
        ("app.c", "#include <stdio.h>\nint run(void) { return 0; }\n"),
        ("stdio.h", "int puts(const char *s);\n"),
        ("app.cpp", "#include <vector>\nint run() { return 0; }\n"),
        ("vector", "struct vector { int n; };\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let unresolved = |path: &str, module: &str| -> Result<i64> {
        Ok(db.query_row(
            "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file
             WHERE f.path=? AND i.module=? AND i.target IS NULL",
            [path, module],
            |r| r.get(0),
        )?)
    };
    assert_eq!(unresolved("app.go", "fmt")?, 1);
    assert_eq!(unresolved("App.java", "java.util")?, 1);
    assert_eq!(unresolved("app.c", "stdio.h")?, 1);
    assert_eq!(unresolved("app.cpp", "vector")?, 1);
    Ok(())
}

#[test]
fn go_stdlib_import_does_not_match_local_package_dir() -> Result<()> {
    let (tmp, db) = project(&[
        ("pkg/fmt/fmt.go", "package fmt\nfunc Println(s string) {}\n"),
        (
            "app.go",
            "package app\nimport \"fmt\"\nfunc Run() { fmt.Println(\"x\") }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let unresolved: i64 = db.query_row(
        "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file
         WHERE f.path=? AND i.module=? AND i.target IS NULL",
        ["app.go", "fmt"],
        |r| r.get(0),
    )?;
    assert_eq!(unresolved, 1);
    Ok(())
}

#[test]
fn go_root_package_import_resolves_via_go_mod() -> Result<()> {
    let (tmp, db) = project(&[
        ("go.mod", "module example.com/proj\n\ngo 1.22\n"),
        ("util/a_test.go", "package util\nfunc TestWork() {}\n"),
        ("util/z.go", "package util\nfunc Extra() {}\n"),
        (
            "root.go",
            "package proj\nfunc Root() string { return \"ok\" }\n",
        ),
        (
            "util/util.go",
            "package util\nfunc Work() string { return \"u\" }\n",
        ),
        (
            "cmd/app/main.go",
            "package main\nimport \"example.com/proj\"\nimport \"example.com/proj/util\"\nfunc main() { _ = proj.Root(); _ = util.Work() }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let target = |module: &str| -> Result<String> {
        Ok(db.query_row(
            "SELECT t.path FROM code_import i
             JOIN code_file f ON f.id=i.file
             JOIN code_file t ON t.id=i.target
             WHERE f.path=? AND i.module=?",
            ["cmd/app/main.go", module],
            |r| r.get(0),
        )?)
    };
    assert_eq!(target("example.com/proj")?, "root.go");
    assert_eq!(target("example.com/proj/util")?, "util/util.go");
    Ok(())
}

#[test]
fn existing_languages_still_index_and_diff() -> Result<()> {
    for (path, src, added_src, name) in [
        (
            "lib.rs",
            "fn keep() {}\n",
            "fn keep() {}\nfn added() {}\n",
            "keep",
        ),
        (
            "app.js",
            "function keep() { return 1; }\n",
            "function keep() { return 1; }\nfunction added() { return 2; }\n",
            "keep",
        ),
        (
            "app.ts",
            "export function keep() { return 1; }\n",
            "export function keep() { return 1; }\nexport function added() { return 2; }\n",
            "keep",
        ),
        (
            "app.py",
            "def keep():\n    return 1\n",
            "def keep():\n    return 1\ndef added():\n    return 2\n",
            "keep",
        ),
    ] {
        let (tmp, db) = project(&[(path, src)])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        assert_symbol(&index, name, path)?;
        let diff = diff_sources(&[(path, src)], &[(path, added_src)])?;
        assert!(
            diff.files
                .iter()
                .flat_map(|f| &f.changes)
                .any(|c| c.name == "added"),
            "{path} {diff:?}"
        );
    }
    Ok(())
}
