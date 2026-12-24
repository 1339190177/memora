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
fn go_cross_file_calls_follow_lexical_bindings_and_package_names() -> Result<()> {
    let (tmp, db) = project(&[
        ("go.mod", "module example.com/project\n"),
        (
            "helper.go",
            "package app\nfunc helper(x int) int { return x * 2 }\n",
        ),
        (
            "helper_test.go",
            "package app\nfunc testOnly(x int) int { return x }\n",
        ),
        (
            "other_test.go",
            "package app_test\nfunc helper(x int) int { return x }\n",
        ),
        (
            "use_test.go",
            "package app\nfunc useTest(x int) int { return testOnly(x) }\n",
        ),
        (
            "external_test.go",
            "package app_test\nfunc external(x int) int { return helper(x) }\n",
        ),
        (
            "dep/dep.go",
            "package engine\nfunc Convert() int { return 2 }\n",
        ),
        (
            "caller.go",
            r#"package app
import alias "example.com/project/dep"
type local struct{}
func (local) Convert() int { return 3 }
func TopLevel(v int) int {
    return helper(v) + alias.Convert()
}
func Param(v int, helper func(int) int, alias local) int {
    return helper(v) + alias.Convert()
}
func Early(v int) int {
    n := helper(v)
    helper := func(i int) int { return i }
    return helper(n)
}
func Block(v int) int {
    { helper := func(i int) int { return i }; _ = helper(v) }
    return helper(v)
}
func Guard(v int) int {
    if helper := func(i int) int { return i }; helper(v) == 0 {
        return helper(v)
    }
    return helper(v) // after the if
}
func Closure(v int) int {
    helper := func(i int) int { return i }
    return func() int { return helper(v) }()
}
func TypeSwitch(v int) int {
    switch helper := any(helper(v)).(type) {
    case func(int) int:
        return helper(v)
    }
    return helper(v) // after the switch
}
func Range(v int) int {
    for _, helper := range []func(int) int{func(i int) int { return i }} {
        _ = helper(v)
    }
    return helper(v)
}
func Select(v int, stream chan func(int) int) int {
    select {
    case helper := <-stream:
        return helper(v)
    default:
        return helper(v) // default case
    }
}
func Production(v int) int { return testOnly(v) }
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let mut stmt = db.prepare(
        "SELECT s.qualified,c.line,g.path,c.name FROM code_call c
         JOIN code_symbol s ON s.id=c.caller JOIN code_symbol t ON t.id=c.target
         JOIN code_file g ON g.id=t.file
         WHERE t.qualified=t.name AND c.name IN ('helper','Convert','testOnly')
         ORDER BY s.qualified,c.line,c.name",
    )?;
    let lines = fs::read_to_string(root.join("caller.go"))?;
    let actual = stmt
        .query_map([], |row| {
            let owner: String = row.get(0)?;
            let line: i64 = row.get(1)?;
            let path: String = row.get(2)?;
            let name: String = row.get(3)?;
            Ok((owner, line, path, name))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let expected = [
        ("Block", "return helper(v)", "helper.go", "helper"),
        ("Early", "n := helper(v)", "helper.go", "helper"),
        (
            "Guard",
            "return helper(v) // after the if",
            "helper.go",
            "helper",
        ),
        ("Range", "return helper(v)", "helper.go", "helper"),
        (
            "Select",
            "return helper(v) // default case",
            "helper.go",
            "helper",
        ),
        (
            "TopLevel",
            "return helper(v) + alias.Convert()",
            "dep/dep.go",
            "Convert",
        ),
        (
            "TopLevel",
            "return helper(v) + alias.Convert()",
            "helper.go",
            "helper",
        ),
        (
            "TypeSwitch",
            "switch helper := any(helper(v)).(type) {",
            "helper.go",
            "helper",
        ),
        (
            "TypeSwitch",
            "return helper(v) // after the switch",
            "helper.go",
            "helper",
        ),
    ];
    let mut expected: Vec<_> = expected
        .into_iter()
        .map(|(owner, source, path, name)| {
            let body = lines.find(&format!("func {owner}(")).unwrap();
            let body_line = lines[..body].lines().count();
            let offset = lines[body..]
                .lines()
                .position(|line| line.trim() == source)
                .unwrap();
            (
                owner.to_owned(),
                (body_line + offset + 1) as i64,
                path.to_owned(),
                name.to_owned(),
            )
        })
        .collect();
    expected.extend([
        (
            "external".to_owned(),
            2,
            "other_test.go".to_owned(),
            "helper".to_owned(),
        ),
        (
            "useTest".to_owned(),
            2,
            "helper_test.go".to_owned(),
            "testOnly".to_owned(),
        ),
    ]);
    assert_eq!(actual, expected);
    let full = index.impact("helper", Some("helper.go"), 1)?;
    assert!(full.callers.iter().all(|link| link.symbol.name != "Param"));
    Ok(())
}

#[test]
fn go_field_relations_follow_lexical_types_and_packages() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        ("go.mod", "module example.com/graph\n"),
        (
            "ledger.go",
            r#"package fixtures

type Ledger struct {
    Total int
}

func (l Ledger) Add(amount int) int {
    return l.Total + amount
}

func LedgerDouble(amount int) int {
    ledger := Ledger{}
    return ledger.Add(amount) * 2
}
"#,
        ),
        (
            "state.go",
            r#"package fixtures

type Balance struct {
    Total, Pending int
    *Ledger
    Balance int
}
"#,
        ),
        (
            "edit.go",
            r#"package fixtures

func Update(b *Balance) {
    b.Pending = 1
    b.Total += 2
    b.Balance++
    _ = b.Ledger
}

func FromLiteral() int {
    ledger := &Ledger{}
    return ledger.Total
}

func Shadow(original Ledger) int {
    first := original.Total
    {
        type Ledger struct { Total int }
        original := Ledger{}
        return first + original.Total
    }
}

func RangeShadow(b *Balance, items []struct{ Total int }) {
    for _, b := range items {
        _ = b.Total
    }
}

func SameLine(l Ledger, b Balance) { _ = l.Total; { l := b; _ = l.Total } }
"#,
        ),
        (
            "extra_test.go",
            r#"package fixtures_test

type Ledger struct { Total int }

func Outside(l Ledger) int { return l.Total }
"#,
        ),
        (
            "types/v2/store.go",
            r#"package balances

type Ledger struct {
    Total int
    private int
}
"#,
        ),
        (
            "imported/imported.go",
            r#"package imported

import "example.com/graph/types/v2"

func Remote(l *balances.Ledger) int { return l.Total }
"#,
        ),
        (
            "aliased/aliased.go",
            r#"package aliased

import store "example.com/graph/types/v2"

func Remote(l *store.Ledger) int { return l.Total }
func Invalid(l *store.Ledger) int { return l.private }
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let id = |path: &str, kind: &str, name: &str| format!("compound-v1:{path}:{kind}:{name}");
    let field = |path, name| id(path, "field", name);
    let function = |path, name| id(path, "function", name);
    let local_total = field("ledger.go", "Ledger::Total");
    let remote_total = field("types/v2/store.go", "Ledger::Total");
    let external_test_total = field("extra_test.go", "Ledger::Total");
    let balance_total = field("state.go", "Balance::Total");
    let pending = field("state.go", "Balance::Pending");
    let repeated_owner = field("state.go", "Balance::Balance");
    let embedded = field("state.go", "Balance::Ledger");
    let update = function("edit.go", "Update");

    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            for symbol in [
                &local_total,
                &remote_total,
                &external_test_total,
                &balance_total,
                &pending,
                &repeated_owner,
                &embedded,
            ] {
                assert!(
                    rows.iter().any(|row| row["id"] == symbol.as_str()),
                    "{profile:?} is missing {symbol}",
                );
            }
            let targets = |kind: &str, source: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .filter(|to| !to.starts_with("unresolved:"))
                    .collect::<std::collections::BTreeSet<_>>()
            };
            let full = profile == Full;
            for (kind, source, expected) in [
                (
                    "READS_FIELD",
                    function("ledger.go", "Ledger::Add"),
                    vec![local_total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function("edit.go", "FromLiteral"),
                    vec![local_total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function("edit.go", "Shadow"),
                    vec![local_total.as_str()],
                ),
                ("READS_FIELD", function("edit.go", "RangeShadow"), vec![]),
                ("READS_FIELD", function("edit.go", "SameLine"), vec![]),
                (
                    "READS_FIELD",
                    function("extra_test.go", "Outside"),
                    vec![external_test_total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function("imported/imported.go", "Remote"),
                    vec![remote_total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function("aliased/aliased.go", "Remote"),
                    vec![remote_total.as_str()],
                ),
                (
                    "READS_FIELD",
                    function("aliased/aliased.go", "Invalid"),
                    vec![],
                ),
                (
                    "READS_FIELD",
                    update.clone(),
                    vec![
                        balance_total.as_str(),
                        repeated_owner.as_str(),
                        embedded.as_str(),
                    ],
                ),
                (
                    "WRITES_FIELD",
                    update.clone(),
                    vec![
                        balance_total.as_str(),
                        pending.as_str(),
                        repeated_owner.as_str(),
                    ],
                ),
                (
                    "ACCESSES",
                    update.clone(),
                    vec![
                        balance_total.as_str(),
                        pending.as_str(),
                        repeated_owner.as_str(),
                        embedded.as_str(),
                    ],
                ),
            ] {
                let expected = if full {
                    expected.into_iter().collect()
                } else {
                    Default::default()
                };
                assert_eq!(
                    targets(kind, &source),
                    expected,
                    "{profile:?} {kind} {source}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn go_package_metadata_is_rebuilt_for_existing_indexes() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "ledger.go",
            "package books\ntype Ledger struct { Total int }\n",
        ),
        (
            "read.go",
            "package books\nfunc Read(l Ledger) int { return l.Total }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let read_target = || -> Result<String> {
        Ok(db.query_row(
            "SELECT s.stable_id FROM code_rel r JOIN code_symbol s ON s.id=r.target
             WHERE r.kind='READS_FIELD' AND r.name='Total'",
            [],
            |row| row.get(0),
        )?)
    };
    let original = read_target()?;
    // Recreate the table and stale parser version written by the previous schema.
    db.execute_batch(
        "ALTER TABLE code_package RENAME TO code_go_package;
         UPDATE code_blob SET version=zeroblob(32);",
    )?;
    assert_eq!(index.refresh()?.updated, 2);
    assert_eq!(read_target()?, original);
    Ok(())
}

#[test]
fn jvm_members_resolve_by_package_import_and_lexical_type() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;
    use std::collections::BTreeSet;

    let java = "books/Ledger.java";
    let kotlin = "local/Ledger.kt";
    let java_client = "clients/JavaClient.java";
    let kotlin_client = "clients/Client.kt";
    let (tmp, db) = project(&[
        (
            java,
            r#"
package books;
public class Ledger {
    public int total, pending;
    public Ledger() {}
    public int add(int amount) { return total + amount; }
    public void update(int amount) { this.total += amount; pending = amount; }
    public int shadow(int total) { return total + 1; }
    public int duplicate() { return 0; }
    public int duplicate(int x) { return x; }
    public static int ledgerDouble(int amount) {
        Ledger ledger = new Ledger();
        return ledger.add(amount) * 2;
    }
}
"#,
        ),
        (
            kotlin,
            r#"
package local
class Ledger(var total: Int = 0) {
    var pending: Int = 0
    fun add(amount: Int): Int { return total + amount }
    fun update(amount: Int) {
        this.total += amount
        pending = amount
    }
    fun shadow(total: Int): Int { return total + 1 }
}
fun ledgerDouble(amount: Int): Int {
    val ledger = Ledger()
    return ledger.add(amount) * 2
}
"#,
        ),
        (
            java_client,
            r#"
package clients;
import books.Ledger;
class JavaClient {
    int imported(Ledger receiver) { return receiver.add(receiver.total); }
    int overloaded(Ledger receiver) { return receiver.duplicate(); }
}
"#,
        ),
        (
            kotlin_client,
            r#"
package clients
import books.Ledger as BooksLedger
import local.Ledger as LocalLedger
fun imported(receiver: BooksLedger): Int { return receiver.add(receiver.total) }
fun inferred(): Int { return LocalLedger().add(1) }
fun shadowed(LocalLedger: () -> Int): Int { return LocalLedger() }
class MemberShadow(val LocalLedger: () -> Int) {
    fun invoke(): Int { return LocalLedger() }
}
fun factoryShadow(): Int {
    fun LocalLedger(): Int { return 0 }
    val value = LocalLedger()
    return value.add(1)
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let id = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let field = |path, name| id(path, "field", name);
    let function = |path, name| id(path, "function", name);
    let class = |path| id(path, "type", "Ledger");
    let java_add = function(java, "Ledger::add");
    let kotlin_add = function(kotlin, "Ledger::add");
    let java_double = function(java, "Ledger::ledgerDouble");
    let kotlin_double = function(kotlin, "ledgerDouble");
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            for path in [java, kotlin] {
                for name in ["Ledger::total", "Ledger::pending"] {
                    let id = field(path, name);
                    assert!(rows.iter().any(|row| row["id"] == id), "{profile:?} {id}");
                }
            }
            let targets = |kind: &str, source: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .filter(|to| !to.starts_with("unresolved:"))
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            };
            let expect = |kind, source: &str, expected: Vec<String>| {
                assert_eq!(
                    targets(kind, source),
                    expected.into_iter().collect(),
                    "{profile:?} {kind} {source}"
                );
            };
            for (caller, callee, path) in [
                (&java_double, &java_add, java),
                (&kotlin_double, &kotlin_add, kotlin),
            ] {
                let linked = profile != SyntaxOnly;
                expect(
                    "CALLS",
                    caller,
                    linked.then(|| callee.clone()).into_iter().collect(),
                );
                expect(
                    "CONSTRUCTS",
                    caller,
                    linked.then(|| class(path)).into_iter().collect(),
                );
                let full = profile == Full;
                let total = field(path, "Ledger::total");
                expect(
                    "READS_FIELD",
                    callee,
                    full.then(|| total.clone()).into_iter().collect(),
                );
                let updater = function(path, "Ledger::update");
                expect(
                    "READS_FIELD",
                    &updater,
                    full.then(|| total.clone()).into_iter().collect(),
                );
                expect(
                    "WRITES_FIELD",
                    &updater,
                    if full {
                        vec![total, field(path, "Ledger::pending")]
                    } else {
                        vec![]
                    },
                );
                expect("READS_FIELD", &function(path, "Ledger::shadow"), vec![]);
            }
            for source in [
                function(java_client, "JavaClient::imported"),
                function(kotlin_client, "imported"),
            ] {
                expect(
                    "CALLS",
                    &source,
                    (profile != SyntaxOnly)
                        .then(|| java_add.clone())
                        .into_iter()
                        .collect(),
                );
                expect(
                    "READS_FIELD",
                    &source,
                    (profile == Full)
                        .then(|| field(java, "Ledger::total"))
                        .into_iter()
                        .collect(),
                );
            }
            expect(
                "CALLS",
                &function(kotlin_client, "inferred"),
                (profile != SyntaxOnly)
                    .then(|| kotlin_add.clone())
                    .into_iter()
                    .collect(),
            );
            expect(
                "CONSTRUCTS",
                &function(kotlin_client, "inferred"),
                (profile != SyntaxOnly)
                    .then(|| class(kotlin))
                    .into_iter()
                    .collect(),
            );
            expect(
                "CALLS",
                &function(java_client, "JavaClient::overloaded"),
                vec![],
            );
            for caller in ["shadowed", "factoryShadow", "MemberShadow::invoke"] {
                let caller = function(kotlin_client, caller);
                expect("CONSTRUCTS", &caller, vec![]);
                assert!(!targets("CALLS", &caller).contains(&kotlin_add));
            }
        }
    }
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
fn csharp_links_qualified_symbols_in_working_and_committed_snapshots() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "Ledger.cs",
            r#"using System;
namespace Accounting.Core
{
    public class Ledger
    {
        public int Total { get; set; }
        private int balance, pending;
        public Ledger() {}
        public int Add(int amount) => this.Combine(amount);
        private int Combine(int amount) => Total + amount;
        public void Overloaded() {}
        public void Overloaded(int amount) {}
    }
}
"#,
        ),
        (
            "App.cs",
            r#"namespace Accounting.Core;
public static class LedgerHelper
{
    public static int Double(int amount)
    {
        var ledger = new Ledger();
        ledger.Overloaded();
        return ledger.Add(amount) * 2;
    }
    public static int Typed(global::Accounting.Core.Ledger ledger, int amount)
    {
        return ledger.Add(amount);
    }
    public static void Dynamic(dynamic ledger) { ledger.Add(1); }
}
"#,
        ),
        (
            "Other.cs",
            "namespace Unrelated; class Ledger { public int Add(int amount) => 0; }",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for name in ["Total", "balance", "pending"] {
        assert_symbol(&index, name, "Ledger.cs")?;
    }
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .contains(&"csharp".into())
    );

    let ledger = "compound-v1:Ledger.cs:type:Accounting::Core::Ledger";
    let add = "compound-v1:Ledger.cs:function:Accounting::Core::Ledger::Add";
    let combine = "compound-v1:Ledger.cs:function:Accounting::Core::Ledger::Combine";
    let double = "compound-v1:App.cs:function:Accounting::Core::LedgerHelper::Double";
    let typed = "compound-v1:App.cs:function:Accounting::Core::LedgerHelper::Typed";
    let dynamic = "compound-v1:App.cs:function:Accounting::Core::LedgerHelper::Dynamic";
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let has_edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            assert!(
                rows.iter()
                    .any(|row| row["id"] == ledger && row["language"] == "csharp")
            );
            assert!(
                rows.iter().any(|row| row["id"]
                    == "compound-v1:Ledger.cs:property:Accounting::Core::Ledger::Total")
            );
            assert!(rows.iter().any(|row| row["id"]
                == "compound-v1:Ledger.cs:function:Accounting::Core::Ledger::Ledger"));
            assert_eq!(
                has_edge("CONSTRUCTS", double, ledger),
                profile != SyntaxOnly,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", double, add),
                profile != SyntaxOnly,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", typed, add),
                profile != SyntaxOnly,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", add, combine),
                profile != SyntaxOnly,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("PARAM_TYPE", typed, ledger),
                profile == Full,
                "{snapshot}"
            );
            assert!(!has_edge("CALLS", dynamic, add), "{snapshot}");
            assert!(!rows.iter().any(|row| {
                row["type"] == "CALLS"
                    && row["from_id"] == double
                    && row["to_id"].as_str().is_some_and(|target| {
                        target.starts_with("compound-v1:") && target.contains("Overloaded")
                    })
            }));
        }
    }
    Ok(())
}

#[test]
fn php_links_namespace_imports_constructors_and_stable_receivers() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "Ledger.php",
            r#"<?php
namespace Vendor\Books {
    class Ledger {
        private int $total = 0;
        public function add(int $amount): int {
            return $this->total + $amount;
        }
        public static function adjust(int $amount): int {
            return $amount + 1;
        }
        public static function combine(int $amount): int {
            return self::Adjust($amount);
        }
    }
    function amount(int $value): int { return $value; }
    function local(int $amount): int {
        $ledger = new Ledger();
        return $ledger->add($amount);
    }
}
"#,
        ),
        (
            "App.php",
            r#"<?php
namespace App\Billing;
use Vendor\Books\Ledger as BooksLedger;
use function Vendor\Books\amount as gross;

function doubleAmount(int $amount): int {
    $ledger = new BooksLedger();
    return $ledger->ADD(gross($amount)) * 2;
}
function typed(BooksLedger $ledger, int $amount): int {
    return $ledger->add($amount);
}
function direct(int $amount): int {
    return (new \Vendor\Books\Ledger())->add($amount);
}
function reassigned(bool $flag, int $amount): int {
    $ledger = new BooksLedger();
    if ($flag) {
        $ledger = new \Other\Ledger();
    }
    return $ledger->add($amount);
}
function unknown(int $amount): int {
    return \Vendor\Books\Ledger\adjust($amount);
}

namespace Other;
class Ledger {
    public function add(int $amount): int { return $amount; }
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "total", "Ledger.php")?;

    let ledger = r"compound-v1:Ledger.php:type:Vendor\Books\Ledger";
    let field = r"compound-v1:Ledger.php:field:Vendor\Books\Ledger::total";
    let add = r"compound-v1:Ledger.php:function:Vendor\Books\Ledger::add";
    let adjust = r"compound-v1:Ledger.php:function:Vendor\Books\Ledger::adjust";
    let combine = r"compound-v1:Ledger.php:function:Vendor\Books\Ledger::combine";
    let gross = r"compound-v1:Ledger.php:function:Vendor\Books\amount";
    let local = r"compound-v1:Ledger.php:function:Vendor\Books\local";
    let caller = |name| format!(r"compound-v1:App.php:function:App\Billing\{name}");
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let has_edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            assert!(
                rows.iter()
                    .any(|row| row["id"] == ledger && row["language"] == "php")
            );
            assert!(has_edge("CONTAINS", ledger, field), "{snapshot}");
            for (kind, from, to) in [
                ("CONSTRUCTS", caller("doubleAmount"), ledger),
                ("CONSTRUCTS", caller("direct"), ledger),
                ("CONSTRUCTS", local.to_owned(), ledger),
                ("CALLS", caller("doubleAmount"), add),
                ("CALLS", caller("doubleAmount"), gross),
                ("CALLS", caller("typed"), add),
                ("CALLS", caller("direct"), add),
                ("CALLS", local.to_owned(), add),
                ("CALLS", combine.to_owned(), adjust),
            ] {
                assert_eq!(
                    has_edge(kind, &from, to),
                    profile != SyntaxOnly,
                    "{kind} {from} {to}\n{snapshot}"
                );
            }
            assert!(!has_edge("CALLS", &caller("unknown"), adjust), "{snapshot}");
            assert!(
                !rows.iter().any(|row| row["type"] == "CALLS"
                    && row["from_id"] == caller("reassigned")
                    && row["to_id"]
                        .as_str()
                        .is_some_and(|target| target.starts_with("compound-v1:"))),
                "{snapshot}"
            );
        }
    }
    Ok(())
}

#[test]
fn shell_links_literal_calls_and_sources_in_working_and_committed_snapshots() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "scripts/common.sh",
            r#"#!/usr/bin/env bash
ledger_add() {
    local amount="$1"
    echo $((amount + 1))
}
ledger_double() {
    ledger_add "$1"
}
colliding() { echo common; }
"#,
        ),
        ("scripts/duplicate.sh", "colliding() { echo duplicate; }\n"),
        (
            ".zshrc",
            r#"source "./scripts/common.sh"
. ./scripts/duplicate.sh
autoload -Uz unrelated
alias wrapped='command echo'

function local_shell() {
    local -a amounts=(1 2)
    print $amounts[1]
}
function wrapped() { print wrapped; }
function run_shell() {
    local_shell
    ledger_double 2
    colliding
    wrapped
    command ledger_add 3
    unrelated
    "$runtime_command"
}
function quoted_call() {
    'wrapped'
}
"#,
        ),
        ("unrelated.zsh", "unrelated() { print unrelated; }\n"),
        (
            "nested/run.zsh",
            r#"source ./lib.sh
run_ambiguous() { ambig; }
"#,
        ),
        ("lib.sh", "ambig() { echo root; }\n"),
        ("nested/lib.sh", "ambig() { echo nested; }\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let bash_add = "compound-v1:scripts/common.sh:function:ledger_add";
    let bash_double = "compound-v1:scripts/common.sh:function:ledger_double";
    let zsh_local = "compound-v1:.zshrc:function:local_shell";
    let zsh_wrapper = "compound-v1:.zshrc:function:wrapped";
    let zsh_run = "compound-v1:.zshrc:function:run_shell";
    let zsh_quoted = "compound-v1:.zshrc:function:quoted_call";
    let zsh_ambiguous = "compound-v1:nested/run.zsh:function:run_ambiguous";
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let has_edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            assert!(
                rows.iter()
                    .any(|row| row["id"] == bash_add && row["language"] == "bash")
            );
            assert!(
                rows.iter()
                    .any(|row| row["id"] == zsh_run && row["language"] == "zsh")
            );
            let relations = profile != SyntaxOnly;
            assert_eq!(
                has_edge("CALLS", bash_double, bash_add),
                relations,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", zsh_run, zsh_local),
                relations,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", zsh_run, bash_double),
                relations,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("CALLS", zsh_quoted, zsh_wrapper),
                relations,
                "{snapshot}"
            );
            assert_eq!(
                has_edge("IMPORTS", "file:.zshrc", "file:scripts/common.sh"),
                relations,
                "{snapshot}"
            );
            assert!(
                !rows.iter().any(|row| {
                    row["type"] == "CALLS"
                        && (row["from_id"] == zsh_ambiguous
                            || row["from_id"] == zsh_run
                                && row["to_id"] != zsh_local
                                && row["to_id"] != bash_double)
                }),
                "{snapshot}"
            );
        }
    }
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
fn sql_indexes_symbols_references_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "schema.sql",
            "CREATE TABLE orgs (id INT PRIMARY KEY);\nCREATE TABLE users (\n  id INT PRIMARY KEY,\n  org_id INT REFERENCES orgs(id)\n);\nCREATE VIEW active_users AS SELECT id FROM users;\nCREATE FUNCTION add_one(a INT) RETURNS INT AS $$ SELECT a + 1 $$ LANGUAGE SQL;\nCREATE PROCEDURE refresh() LANGUAGE SQL AS $$ DELETE FROM users $$;\nCREATE INDEX users_id_idx ON users(id);\nWITH recent AS (SELECT id FROM users) SELECT add_one(1) FROM recent;\n",
        ),
        ("schema.ddl", "CREATE TABLE audit_log (id INT);\n"),
        ("report.dml", "SELECT id FROM users;\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "users", "schema.sql")?;
    assert_symbol(&index, "orgs", "schema.sql")?;
    assert_symbol(&index, "active_users", "schema.sql")?;
    assert_symbol(&index, "add_one", "schema.sql")?;
    assert_symbol(&index, "refresh", "schema.sql")?;
    assert_symbol(&index, "users_id_idx", "schema.sql")?;
    assert_symbol(&index, "recent", "schema.sql")?;
    assert_symbol(&index, "audit_log", "schema.ddl")?;
    let users = index.impact("users", Some("schema.sql"), 1)?;
    assert!(
        users
            .type_consumers
            .iter()
            .any(|n| n.symbol.name == "active_users" || n.symbol.name == "users"),
        "{users:?}"
    );
    let add_one = index.impact("add_one", Some("schema.sql"), 1)?;
    assert!(
        add_one.callers.iter().any(|n| n.symbol.name == "recent")
            || add_one.callers.iter().any(|n| n.symbol.name == "add_one"),
        "{add_one:?}"
    );
    let diff = diff_sources(
        &[("schema.sql", "CREATE TABLE keep (id INT);\n")],
        &[(
            "schema.sql",
            "CREATE TABLE keep (id INT);\nCREATE TABLE added (id INT);\n",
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
fn sql_migrations_keep_quoted_index_definitions_in_both_graph_views() -> Result<()> {
    let path = "migration.sql";
    let (tmp, db) = project(&[(
        path,
        r#"CREATE TYPE "public"."Status" AS ENUM ('A');
ALTER TYPE "public"."Status" ADD VALUE 'B';
CREATE TABLE "public"."Item" ("id" TEXT, "email" TEXT);
CREATE UNIQUE INDEX "Item_email_key" ON "public"."Item"("email");
DROP INDEX IF EXISTS public.old_email_idx;
CREATE INDEX "Item_id_idx" ON "public"."Item"("id");
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for name in ["Item_email_key", "Item_id_idx"] {
        let current = index.def(name, Some(path))?;
        let committed = index.def_revision("HEAD", name, Some(path))?;
        assert_eq!(current.definitions.len(), 1, "{name}");
        assert_eq!(committed.definitions.len(), 1, "{name}");
        assert_eq!(current.definitions[0].id, committed.definitions[0].id);
    }
    Ok(())
}

#[test]
fn cobol_indexes_symbols_copy_call_perform_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "CUSTOMER.CPY",
            "       01  CUSTOMER-RECORD.\n           05  CUSTOMER-ID PIC X(10).\n",
        ),
        (
            "SUBPROG.CBL",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. SUBPROG.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           STOP RUN.\n",
        ),
        (
            "HELLO.COB",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. HELLO-WORLD.\n       DATA DIVISION.\n       FILE SECTION.\n       FD  CUSTOMER-FILE.\n       01  CUSTOMER-RECORD.\n           05  CUSTOMER-ID PIC X(10).\n       WORKING-STORAGE SECTION.\n       COPY CUSTOMER.\n       PROCEDURE DIVISION.\n       MAIN-SECTION SECTION.\n       HELLO-PARA.\n           CALL \"SUBPROG\".\n           PERFORM HELPER-PARA.\n           STOP RUN.\n       HELPER-PARA.\n           STOP RUN.\n",
        ),
        (
            "batch.cobol",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. BATCH-JOB.\n       PROCEDURE DIVISION.\n       START-PARA.\n           STOP RUN.\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "HELLO-WORLD", "HELLO.COB")?;
    assert_symbol(&index, "MAIN-SECTION", "HELLO.COB")?;
    assert_symbol(&index, "HELLO-PARA", "HELLO.COB")?;
    assert_symbol(&index, "HELPER-PARA", "HELLO.COB")?;
    assert_symbol(&index, "CUSTOMER-FILE", "HELLO.COB")?;
    assert_symbol(&index, "CUSTOMER-RECORD", "HELLO.COB")?;
    assert_symbol(&index, "CUSTOMER-RECORD", "CUSTOMER.CPY")?;
    assert_symbol(&index, "SUBPROG", "SUBPROG.CBL")?;
    assert_symbol(&index, "BATCH-JOB", "batch.cobol")?;
    let main = index.impact("HELLO-PARA", Some("HELLO.COB"), 1)?;
    assert!(
        main.callees.iter().any(|n| n.symbol.name == "SUBPROG"),
        "{main:?}"
    );
    assert!(
        main.callees.iter().any(|n| n.symbol.name == "HELPER-PARA"),
        "{main:?}"
    );
    let copied: i64 = db.query_row(
        "SELECT count(*) FROM code_import i
         JOIN code_file f ON f.id=i.file
         JOIN code_file t ON t.id=i.target
         WHERE f.path=? AND i.module=? AND t.path=?",
        ["HELLO.COB", "CUSTOMER", "CUSTOMER.CPY"],
        |r| r.get(0),
    )?;
    assert_eq!(copied, 1, "COPY CUSTOMER should resolve to CUSTOMER.CPY");
    let diff = diff_sources(
        &[(
            "HELLO.CBL",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. HELLO.\n       PROCEDURE DIVISION.\n       KEEP-PARA.\n           STOP RUN.\n",
        )],
        &[(
            "HELLO.CBL",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. HELLO.\n       PROCEDURE DIVISION.\n       KEEP-PARA.\n           STOP RUN.\n       ADDED-PARA.\n           STOP RUN.\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "ADDED-PARA" || c.name == "HELLO::ADDED-PARA"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn graphql_indexes_symbols_implements_spreads_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "schema.graphql",
            "interface Node { id: ID! }\ntype User implements Node { id: ID! name: String posts: [Post!]! }\ntype Post { id: ID! author: User! }\nunion Search = User | Post\nenum Role { ADMIN USER }\ninput UserInput { name: String! }\nscalar DateTime\ndirective @auth(role: Role!) on FIELD_DEFINITION\n",
        ),
        (
            "ops.gql",
            "fragment UserName on User { name }\nquery GetUser($id: ID!) { user(id: $id) { ...UserName } }\nmutation SaveUser($input: UserInput!) { save(input: $input) { id } }\nsubscription OnUser { userAdded { id } }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "Node", "schema.graphql")?;
    assert_symbol(&index, "User", "schema.graphql")?;
    assert_symbol(&index, "Post", "schema.graphql")?;
    assert_symbol(&index, "Search", "schema.graphql")?;
    assert_symbol(&index, "Role", "schema.graphql")?;
    assert_symbol(&index, "UserInput", "schema.graphql")?;
    assert_symbol(&index, "DateTime", "schema.graphql")?;
    assert_symbol(&index, "auth", "schema.graphql")?;
    assert_symbol(&index, "UserName", "ops.gql")?;
    assert_symbol(&index, "GetUser", "ops.gql")?;
    assert_symbol(&index, "SaveUser", "ops.gql")?;
    assert_symbol(&index, "OnUser", "ops.gql")?;
    let implements =
        index.graph_neighbors("User", Some("schema.graphql"), "IMPLEMENTS", "out", 1)?;
    assert!(
        implements
            .neighbors
            .iter()
            .any(|n| n.symbol.name == "Node" && n.relation == "IMPLEMENTS"),
        "{implements:?}"
    );
    let user = index.impact("User", Some("schema.graphql"), 1)?;
    assert!(
        user.type_consumers
            .iter()
            .any(|n| n.symbol.name == "Post" || n.symbol.name == "UserName"),
        "{user:?}"
    );
    let fragment = index.impact("UserName", Some("ops.gql"), 1)?;
    assert!(
        fragment.callers.iter().any(|n| n.symbol.name == "GetUser"),
        "{fragment:?}"
    );
    let diff = diff_sources(
        &[("schema.graphql", "type Keep { id: ID! }\n")],
        &[(
            "schema.graphql",
            "type Keep { id: ID! }\ntype Added { id: ID! }\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "Added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn protobuf_indexes_symbols_imports_types_and_diff() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "user.proto",
            "syntax = \"proto3\";\npackage demo.v1;\nimport \"address.proto\";\nmessage User {\n  string id = 1;\n  Address address = 2;\n  oneof contact { string email = 3; string phone = 4; }\n}\nenum Role { ROLE_UNSPECIFIED = 0; ADMIN = 1; }\nservice UserService {\n  rpc GetUser (User) returns (User);\n}\n",
        ),
        (
            "address.proto",
            "syntax = \"proto3\";\npackage demo.v1;\nmessage Address { string city = 1; }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "User", "user.proto")?;
    assert_symbol(&index, "Address", "address.proto")?;
    assert_symbol(&index, "Role", "user.proto")?;
    assert_symbol(&index, "UserService", "user.proto")?;
    assert_symbol(&index, "GetUser", "user.proto")?;
    assert_symbol(&index, "contact", "user.proto")?;
    let imported: i64 = db.query_row(
        "SELECT count(*) FROM code_import i
         JOIN code_file f ON f.id=i.file
         JOIN code_file t ON t.id=i.target
         WHERE f.path=? AND i.module=? AND t.path=?",
        ["user.proto", "address.proto", "address.proto"],
        |r| r.get(0),
    )?;
    assert_eq!(imported, 1);
    let user = index.impact("User", Some("user.proto"), 1)?;
    assert!(
        user.type_consumers
            .iter()
            .any(|n| n.symbol.name == "GetUser" || n.symbol.name == "User"),
        "{user:?}"
    );
    let diff = diff_sources(
        &[(
            "user.proto",
            "syntax = \"proto3\";\nmessage Keep { string id = 1; }\n",
        )],
        &[(
            "user.proto",
            "syntax = \"proto3\";\nmessage Keep { string id = 1; }\nmessage Added { string id = 1; }\n",
        )],
    )?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "Added"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn new_language_extensions_are_recognized() {
    use memora_code::{CodeIndex, TrackedTree};
    let capabilities = CodeIndex::capabilities();
    for language in ["sql", "cobol", "graphql", "protobuf"] {
        assert!(
            capabilities
                .semantic_languages
                .iter()
                .any(|item| item == language),
            "{capabilities:?}"
        );
    }
    for path in [
        "schema.sql",
        "schema.ddl",
        "query.dml",
        "HELLO.CBL",
        "HELLO.COB",
        "COPY.CPY",
        "batch.cobol",
        "schema.graphql",
        "ops.gql",
        "user.proto",
    ] {
        assert!(
            TrackedTree::supports(Path::new(path)),
            "expected {path} to be a tracked source"
        );
    }
}

#[test]
fn sql_document_rows_are_reparsed_after_upgrade() -> Result<()> {
    let src = "CREATE TABLE invoice_rows (id INT);\n";
    let (tmp, db) = project(&[("data.sql", src)])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let digest: String = db.query_row(
        "SELECT digest FROM code_file WHERE path='data.sql'",
        [],
        |r| r.get(0),
    )?;
    db.execute("DELETE FROM code_file WHERE path='data.sql'", [])?;
    db.execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
        rusqlite::params![root.to_str().unwrap(), "data.sql", digest],
    )?;
    let file = db.last_insert_rowid();
    db.execute(
        "INSERT INTO code_text(rowid,path,body) VALUES(?,?,?)",
        rusqlite::params![file, "data.sql", src],
    )?;
    let symbols_before: i64 = db.query_row("SELECT count(*) FROM code_symbol", [], |r| r.get(0))?;
    assert_eq!(symbols_before, 0);
    index.refresh()?;
    assert_symbol(&index, "invoice_rows", "data.sql")?;
    Ok(())
}

#[test]
fn sql_dml_comment_and_error_files_stay_searchable() -> Result<()> {
    let (tmp, db) = project(&[
        ("report.sql", "SELECT invoice_rows FROM ledger;\n"),
        ("notes.sql", "-- keep_comment_marker\n"),
        ("broken.sql", "NOT VALID SQL keep_error_marker !!!\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let find = |q| index.search(q, 5, false, &[]);
    assert_eq!(find("invoice_rows")?.hits[0].location.path, "report.sql");
    assert_eq!(
        find("keep_comment_marker")?.hits[0].location.path,
        "notes.sql"
    );
    assert_eq!(
        find("keep_error_marker")?.hits[0].location.path,
        "broken.sql"
    );
    Ok(())
}

#[test]
fn cobol_paragraph_chunks_and_fingerprints_cover_the_body() -> Result<()> {
    let before = "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. HELLO.\n       PROCEDURE DIVISION.\n       KEEP-PARA.\n           STOP RUN.\n";
    let after = "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. HELLO.\n       PROCEDURE DIVISION.\n       KEEP-PARA.\n           DISPLAY \"CHANGED\".\n           STOP RUN.\n";
    let (tmp, db) = project(&[("HELLO.CBL", after)])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let body: String = db.query_row(
        "SELECT c.body FROM code_chunk c
         JOIN code_symbol s ON s.id=c.symbol
         JOIN code_file f ON f.id=s.file
         WHERE f.path='HELLO.CBL' AND s.name='KEEP-PARA'",
        [],
        |r| r.get(0),
    )?;
    assert!(body.contains("DISPLAY"), "{body}");
    assert!(body.contains("STOP RUN"), "{body}");
    let diff = diff_sources(&[("HELLO.CBL", before)], &[("HELLO.CBL", after)])?;
    assert!(
        diff.files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.name == "KEEP-PARA" || c.name == "HELLO::KEEP-PARA"),
        "{diff:?}"
    );
    Ok(())
}

#[test]
fn protobuf_single_line_rpc_owns_request_and_response_types() -> Result<()> {
    let (tmp, db) = project(&[(
        "svc.proto",
        "syntax = \"proto3\";\nmessage Req {}\nmessage Resp {}\nservice S { rpc Foo(Req) returns (Resp); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let foo = index.impact("Foo", Some("svc.proto"), 1)?;
    assert!(
        foo.type_uses.iter().any(|n| n.symbol.name == "Req")
            && foo.type_uses.iter().any(|n| n.symbol.name == "Resp"),
        "{foo:?}"
    );
    let service = index.impact("S", Some("svc.proto"), 1)?;
    assert!(
        !service.type_uses.iter().any(|n| n.symbol.name == "Req"),
        "{service:?}"
    );
    Ok(())
}

#[test]
fn cobol_free_format_nested_quoted_and_replacing_copy() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "FREE.cbl",
            "IDENTIFICATION DIVISION.\nPROGRAM-ID. FREE-PROG.\nPROCEDURE DIVISION.\nFREE-PARA.\n    DISPLAY \"HI\".\n    STOP RUN.\n",
        ),
        (
            "NESTED.cbl",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. OUTER.\n       PROCEDURE DIVISION.\n       OUTER-PARA.\n           STOP RUN.\n       IDENTIFICATION DIVISION.\n       PROGRAM-ID. INNER.\n       PROCEDURE DIVISION.\n       INNER-PARA.\n           STOP RUN.\n       END PROGRAM INNER.\n       END PROGRAM OUTER.\n",
        ),
        ("OTHER.CPY", "       01  OTHER-REC PIC X.\n"),
        (
            "QUOTED.cbl",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. QUOTED.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       COPY 'OTHER.CPY'.\n       PROCEDURE DIVISION.\n       QUOTED-PARA.\n           STOP RUN.\n",
        ),
        (
            "REPL.cbl",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. REPL.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       COPY OTHER REPLACING ==FOO== BY ==BAR==.\n       PROCEDURE DIVISION.\n       REPL-PARA.\n           STOP RUN.\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "FREE-PROG", "FREE.cbl")?;
    assert_symbol(&index, "FREE-PARA", "FREE.cbl")?;
    assert_symbol(&index, "OUTER", "NESTED.cbl")?;
    assert_symbol(&index, "INNER", "NESTED.cbl")?;
    let inner = index.def("INNER", Some("NESTED.cbl"))?;
    assert_eq!(inner.definitions[0].qualified, "INNER");
    let quoted: i64 = db.query_row(
        "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file
         WHERE f.path='QUOTED.cbl' AND i.module LIKE '%OTHER%'",
        [],
        |r| r.get(0),
    )?;
    assert!(quoted >= 1, "quoted COPY should emit an import");
    let replacing: i64 = db.query_row(
        "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file
         WHERE f.path='REPL.cbl' AND i.module LIKE '%OTHER%'",
        [],
        |r| r.get(0),
    )?;
    assert!(replacing >= 1, "COPY REPLACING should still emit an import");
    Ok(())
}

#[test]
fn cobol_fixed_format_sequence_numbers_and_free_format_lines() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "SEQ.cbl",
            "000100 IDENTIFICATION DIVISION.\n000200 PROGRAM-ID. APROG.\n000300 PROCEDURE DIVISION.\n000400 A-PARA.\n000500     STOP RUN.\n",
        ),
        (
            "SEQID.cbl",
            "000100 IDENTIFICATION DIVISION.                                         IDAREA01\n000150* COMMENT\n000200 PROGRAM-ID. SEQID.\n000300 PROCEDURE DIVISION.\n000400 B-PARA.\n001000     STOP RUN.\n",
        ),
        (
            "FREE.cbl",
            "IDENTIFICATION DIVISION.\nPROGRAM-ID. FREE-PROG.\nPROCEDURE DIVISION.\nFREE-PARA.\n    DISPLAY \"HI\".\n    STOP RUN.\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_symbol(&index, "APROG", "SEQ.cbl")?;
    assert_symbol(&index, "A-PARA", "SEQ.cbl")?;
    assert_symbol(&index, "SEQID", "SEQID.cbl")?;
    assert_symbol(&index, "B-PARA", "SEQID.cbl")?;
    assert_symbol(&index, "FREE-PROG", "FREE.cbl")?;
    assert_symbol(&index, "FREE-PARA", "FREE.cbl")?;
    let fake: i64 = db.query_row(
        "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.path IN ('SEQ.cbl','SEQID.cbl') AND s.name GLOB '[0-9][0-9][0-9][0-9][0-9][0-9]'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(fake, 0, "sequence numbers must not become symbols");
    let free = index.def("FREE-PARA", Some("FREE.cbl"))?;
    assert_eq!(free.definitions[0].start, 4);
    Ok(())
}

#[test]
fn protobuf_same_rpc_name_in_two_services_keeps_distinct_types() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "single.proto",
            "syntax = \"proto3\";\nmessage A {}\nmessage B {}\nmessage C {}\nmessage D {}\nservice S1 { rpc Get(A) returns (B); }\nservice S2 { rpc Get(C) returns (D); }\n",
        ),
        (
            "multi.proto",
            "syntax = \"proto3\";\nmessage A {}\nmessage B {}\nmessage C {}\nmessage D {}\nservice S1 {\n  rpc Get(A) returns (B);\n}\nservice S2 {\n  rpc Get(C) returns (D);\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for path in ["single.proto", "multi.proto"] {
        let s1 = index.graph_neighbors("S1::Get", Some(path), "USES_TYPE", "out", 1)?;
        let s2 = index.graph_neighbors("S2::Get", Some(path), "USES_TYPE", "out", 1)?;
        let names = |result: &memora_code::NeighborResult| {
            result
                .neighbors
                .iter()
                .map(|n| n.symbol.name.clone())
                .collect::<Vec<_>>()
        };
        let left = names(&s1);
        let right = names(&s2);
        assert!(
            left.iter().any(|n| n == "A") && left.iter().any(|n| n == "B"),
            "{path} {s1:?}"
        );
        assert!(!left.iter().any(|n| n == "C" || n == "D"), "{path} {s1:?}");
        assert!(
            right.iter().any(|n| n == "C") && right.iter().any(|n| n == "D"),
            "{path} {s2:?}"
        );
        assert!(!right.iter().any(|n| n == "A" || n == "B"), "{path} {s2:?}");
    }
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

#[test]
fn ruby_and_lua_resolve_file_local_calls_in_each_graph_profile() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "ledger.rb",
            r#"module Books
  class Ledger
    def initialize
      @total = 0
    end
    def add(amount)
      @total + amount
    end
    def checked?(amount)
      self.add(amount) > 0
    end
    def self.lookup
      1
    end
  end
end

def ledger_double(amount)
  ledger = Books::Ledger.new
  ledger.add(amount) * 2
end

def different_dispatch(input)
  ledger = Books::Ledger.new
  ledger = input if input
  ledger.add(1)
  input.add(2)
  Books::Ledger.lookup()
end

def conditional_dispatch(input)
  ledger = Books::Ledger.new
  if input
    ledger = input
    ledger.add(1)
  end
end
"#,
        ),
        (
            "another.rb",
            "module Books\n  class Ledger\n    def add(n) = 0\n  end\nend\n",
        ),
        (
            "ledger.lua",
            r#"local Ledger = {}
Ledger.__index = Ledger

function Ledger.new()
  return setmetatable({ total = 0 }, Ledger)
end

function Ledger:add(amount)
  return self.total + amount
end

local function ledger_double(amount)
  local ledger = Ledger.new()
  return Ledger.add(ledger, amount) * 2
end

local function call_colon(amount)
  return Ledger:add(amount)
end

local function shadowed(Ledger)
  return Ledger.add(nil, 0)
end

local function dynamic(key)
  return Ledger[key](nil, 0)
end

local function remote()
  return external()
end

function Ledger.replaceable() return 1 end
Ledger.replaceable = other_callback
local function replaced_member()
  return Ledger.replaceable()
end

do
  local function hidden_target() return 0 end
end
local function outside_block()
  return hidden_target()
end

return ledger_double
"#,
        ),
        (
            "another.lua",
            "local Ledger = {}\nfunction Ledger.add(a) return a end\nfunction external() return 0 end\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let capabilities = CodeIndex::capabilities();
    for language in ["ruby", "lua"] {
        assert!(
            capabilities
                .semantic_languages
                .iter()
                .any(|entry| entry == language)
        );
    }
    index.refresh()?;
    let ruby = |kind, name| format!("compound-v1:ledger.rb:{kind}:{name}");
    let lua = |name| format!("compound-v1:ledger.lua:function:{name}");
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            for (id, language) in [
                (ruby("type", "Books::Ledger"), "ruby"),
                (ruby("function", "Books::Ledger::initialize"), "ruby"),
                (ruby("function", "Books::Ledger::checked?"), "ruby"),
                (lua("Ledger::new"), "lua"),
                (lua("Ledger::add"), "lua"),
                (lua("ledger_double"), "lua"),
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id && row["language"] == language),
                    "{profile:?} missing {id}"
                );
            }
            let has_edge = |kind: &str, from: String, to: String| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            assert!(has_edge(
                "CONTAINS",
                ruby("type", "Books::Ledger"),
                ruby("function", "Books::Ledger::initialize"),
            ));
            let relations = profile != SyntaxOnly;
            for (kind, from, to) in [
                (
                    "CONSTRUCTS",
                    ruby("function", "ledger_double"),
                    ruby("type", "Books::Ledger"),
                ),
                (
                    "CALLS",
                    ruby("function", "ledger_double"),
                    ruby("function", "Books::Ledger::add"),
                ),
                (
                    "CALLS",
                    ruby("function", "Books::Ledger::checked?"),
                    ruby("function", "Books::Ledger::add"),
                ),
                (
                    "CALLS",
                    ruby("function", "different_dispatch"),
                    ruby("function", "Books::Ledger::self::lookup"),
                ),
                ("CALLS", lua("ledger_double"), lua("Ledger::new")),
                ("CALLS", lua("ledger_double"), lua("Ledger::add")),
                ("CALLS", lua("call_colon"), lua("Ledger::add")),
            ] {
                assert_eq!(
                    has_edge(kind, from.clone(), to.clone()),
                    relations,
                    "{profile:?} {kind} {from} -> {to}"
                );
            }
            for (from, to) in [
                (
                    ruby("function", "different_dispatch"),
                    ruby("function", "Books::Ledger::add"),
                ),
                (
                    ruby("function", "conditional_dispatch"),
                    ruby("function", "Books::Ledger::add"),
                ),
                (lua("replaced_member"), lua("Ledger::replaceable")),
                (lua("outside_block"), lua("hidden_target")),
                (lua("shadowed"), lua("Ledger::add")),
                (lua("dynamic"), lua("Ledger::add")),
                (
                    lua("remote"),
                    "compound-v1:another.lua:function:external".into(),
                ),
            ] {
                assert!(!has_edge("CALLS", from, to));
            }
        }
    }
    Ok(())
}

#[test]
fn swift_resolves_extension_calls_and_constructors_within_the_target() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "Sources/Accounting/Model/Ledger.swift",
            r#"import Foundation
struct Ledger {
    var total: Int = 0
    var first: Int = 0, callback: () -> Void = {}

    func add(_ amount: Int) -> Int {
        return total + amount
    }

    struct Entry {
        func amount() -> Int { return 1 }
    }
}
struct Entry {
    func amount() -> Int { return -1 }
}
struct Alternate {
    func add(_ amount: Int) -> Int { return amount }
}
func callback() {}
protocol LedgerDelegate {
    func didAdd(_ value: Int)
}
class Report {
    weak var delegate: (any LedgerDelegate)?
    func publish() {
        delegate?.didAdd(1)
    }
    func publishThroughSelf() {
        self.delegate?.didAdd(2)
    }
}
"#,
        ),
        (
            "Sources/Accounting/Features/Totals.swift",
            r#"extension Ledger {
    func twice(_ amount: Int) -> Int {
        return add(amount) * 2
    }
    func addThroughSelf(_ amount: Int) -> Int { return self.add(amount) }

    func shadowed(add: (Int) -> Int) -> Int {
        return add(1)
    }

    func invokeCallback() { callback() }
    func nestedReceiver(_ entry: Entry) -> Int { return entry.amount() }
    func nestedConstructor() -> Int { return Entry().amount() }

    func ambiguous(_ n: Int) -> Int { return n }
    func ambiguous(value: Int) -> Int { return value }
    func choose() -> Int { return ambiguous(1) }
}

extension Ledger.Entry {
    func measure() -> Int { return amount() }
}

func ledgerDouble(_ amount: Int) -> Int {
    let ledger = Ledger()
    return ledger.twice(amount)
}

func delegated(_ receiver: Ledger) -> Int {
    return receiver.add(3)
}

func nested() -> Int {
    return Ledger.Entry().measure()
}

func capture(_ callback: () -> Void) {
    func nested() { callback() }
    nested()
}

func conditionalShadow(_ closure: (() -> Void)?) {
    if let callback = closure { callback() }
}

func conditionalElse(_ closure: (() -> Void)?) {
    if let callback = closure { _ = callback } else { callback() }
}

func guardShadow(_ closure: (() -> Void)?) {
    guard let callback = closure else { return }
    callback()
}

func conditionalTyped(_ ledger: Ledger, _ flag: Bool) -> Int {
    if flag { print(ledger) }
    return ledger.add(2)
}

func factoryShadow(_ Ledger: () -> Alternate) -> Int {
    let value = Ledger()
    return value.add(3)
}

func inOtherTarget() -> Int {
    return ReportsOnly().number()
}
"#,
        ),
        (
            "Sources/Reports/Ledger.swift",
            r#"struct Ledger {
    func add(_ amount: Int) -> Int { return -1 }
}
struct ReportsOnly {
    func number() -> Int { return 0 }
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "swift")
    );
    let model =
        |kind, name| format!("compound-v1:Sources/Accounting/Model/Ledger.swift:{kind}:{name}");
    let totals =
        |name| format!("compound-v1:Sources/Accounting/Features/Totals.swift:function:{name}");
    let ledger = model("type", "Ledger");
    let entry = model("type", "Ledger::Entry");
    let add = model("function", "Ledger::add");
    let did_add = model("function", "LedgerDelegate::didAdd");
    let total = model("field", "Ledger::total");
    let other = "compound-v1:Sources/Reports/Ledger.swift:function:ReportsOnly::number";
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            for id in [
                &ledger,
                &entry,
                &add,
                &total,
                &did_add,
                &model("field", "Ledger::first"),
                &model("field", "Ledger::callback"),
                &totals("Ledger::twice"),
                &totals("Ledger::Entry::measure"),
                &totals("capture::nested"),
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id.as_str() && row["language"] == "swift"),
                    "{profile:?} missing {id}"
                );
            }
            assert!(edge("CONTAINS", &ledger, &total));
            assert!(!rows.iter().any(|row| row["path"]
                == "Sources/Accounting/Features/Totals.swift"
                && row["kind"] == "type"));
            let semantic = profile != SyntaxOnly;
            for (kind, from, to) in [
                (
                    "IMPORTS",
                    "file:Sources/Accounting/Model/Ledger.swift".into(),
                    "external:import:Foundation".into(),
                ),
                ("CONSTRUCTS", totals("ledgerDouble"), ledger.clone()),
                ("CALLS", totals("ledgerDouble"), totals("Ledger::twice")),
                ("CALLS", totals("Ledger::twice"), add.clone()),
                ("CALLS", totals("Ledger::addThroughSelf"), add.clone()),
                ("CALLS", totals("delegated"), add.clone()),
                ("CALLS", totals("conditionalTyped"), add.clone()),
                (
                    "CALLS",
                    totals("conditionalElse"),
                    model("function", "callback"),
                ),
                (
                    "CALLS",
                    totals("Ledger::nestedReceiver"),
                    model("function", "Ledger::Entry::amount"),
                ),
                (
                    "CALLS",
                    totals("Ledger::nestedConstructor"),
                    model("function", "Ledger::Entry::amount"),
                ),
                (
                    "CONSTRUCTS",
                    totals("Ledger::nestedConstructor"),
                    entry.clone(),
                ),
                ("CALLS", totals("nested"), totals("Ledger::Entry::measure")),
                ("CONSTRUCTS", totals("nested"), entry.clone()),
                (
                    "CALLS",
                    totals("Ledger::Entry::measure"),
                    model("function", "Ledger::Entry::amount"),
                ),
                (
                    "CALLS",
                    model("function", "Report::publish"),
                    did_add.clone(),
                ),
                (
                    "CALLS",
                    model("function", "Report::publishThroughSelf"),
                    did_add.clone(),
                ),
            ] {
                assert_eq!(
                    edge(kind, &from, &to),
                    semantic,
                    "{profile:?} {kind} {from} -> {to}"
                );
            }
            assert!(!edge("CALLS", &totals("Ledger::shadowed"), &add));
            for caller in [
                "Ledger::invokeCallback",
                "capture::nested",
                "conditionalShadow",
                "guardShadow",
            ] {
                assert!(
                    !edge("CALLS", &totals(caller), &model("function", "callback")),
                    "{profile:?} incorrectly linked {caller} to the global callback"
                );
            }
            assert!(!edge("CALLS", &totals("factoryShadow"), &add));
            assert!(!edge("CONSTRUCTS", &totals("factoryShadow"), &ledger));
            assert!(!edge(
                "CALLS",
                &totals("Ledger::nestedReceiver"),
                &model("function", "Entry::amount"),
            ));
            assert!(!edge("CALLS", &totals("inOtherTarget"), other));
            assert!(!rows.iter().any(|row| {
                row["type"] == "CALLS"
                    && row["from_id"] == totals("Ledger::choose")
                    && row["to_id"]
                        .as_str()
                        .is_some_and(|id| id.contains("compound-v1:"))
            }));
        }
    }
    Ok(())
}

#[test]
fn scala_links_packages_companions_and_receivers_in_both_graphs() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};

    let ledger_path = "src/accounting/Ledger.scala";
    let app_path = "src/accounting/LedgerApp.scala";
    let outside_path = "src/client/Client.scala";
    let (tmp, db) = project(&[
        (
            ledger_path,
            r#"package example
package accounting

class Ledger(var total: Int = 0) {
  def add(amount: Int): Int = total + amount
  def throughThis(amount: Int): Int = this.add(amount)
}

object Ledger {
  def add(amount: Int): Int = amount * 100
}

object Outer {
  object Inner {
    def run(): Int = 1
  }
}

trait LedgerService {
  def get(): Ledger
}
"#,
        ),
        (
            app_path,
            r#"package example.accounting

object LedgerApp {
  def ledgerDouble(amount: Int): Int = {
    val ledger = new Ledger()
    ledger.add(amount) * 2
  }
  def singleton(amount: Int): Int = Ledger.add(amount)
  def nestedSingleton(): Int = Outer.Inner.run()
  def delegate(ledger: Ledger): Int = ledger.add(2)
  def passthrough(ledger: Ledger): Ledger = ledger
  def shadowed(Ledger: Int => Int): Int = Ledger(3)
  def unknown(ledger: Any): Int = ledger.add(4)
}
"#,
        ),
        (
            outside_path,
            r#"package example.client {
  import example.accounting.{Ledger => Book}
  import example.accounting.Outer.Inner.run

  object Client {
    def fromImport(book: Book): Int = book.add(5)
    def fromConstructor(): Int = (new Book()).add(6)
    def fromSingleton(amount: Int): Int = _root_.example.accounting.Ledger.add(amount)
    def fromNestedSingleton(): Int = _root_.example.accounting.Outer.Inner.run()
    def fromImportedFunction(): Int = run()
    def shadowedImport(): Int = {
      def run(): Int = 7
      run()
    }
  }
}
"#,
        ),
        (
            "src/reports/Ledger.scala",
            r#"package example.reports

class Ledger {
  def add(amount: Int): Int = -amount
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let id = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let model = |kind, name| id(ledger_path, kind, format!("example::accounting::{name}"));
    let app = |name| {
        id(
            app_path,
            "function",
            format!("example::accounting::LedgerApp$::{name}"),
        )
    };
    let client = |name| {
        id(
            outside_path,
            "function",
            format!("example::client::Client$::{name}"),
        )
    };
    let ledger = model("type", "Ledger");
    let singleton = model("object", "Ledger$");
    let field = model("field", "Ledger::total");
    let add = model("function", "Ledger::add");
    let singleton_add = model("function", "Ledger$::add");
    let nested_run = model("function", "Outer$::Inner$::run");
    let report_add = id(
        "src/reports/Ledger.scala",
        "function",
        "example::reports::Ledger::add".into(),
    );

    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "scala")
    );
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            for symbol in [
                &ledger,
                &singleton,
                &field,
                &add,
                &singleton_add,
                &app("ledgerDouble"),
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == symbol.as_str() && row["language"] == "scala"),
                    "{profile:?} missing {symbol}"
                );
            }
            for (owner, member) in [
                (&ledger, &add),
                (&ledger, &field),
                (&singleton, &singleton_add),
            ] {
                assert!(
                    edge("CONTAINS", owner, member),
                    "{profile:?} {owner} -> {member}"
                );
            }
            for (kind, from, to) in [
                (
                    "IMPORTS",
                    format!("file:{outside_path}"),
                    "external:import:example.accounting".into(),
                ),
                ("CONSTRUCTS", app("ledgerDouble"), ledger.clone()),
                ("CALLS", app("ledgerDouble"), add.clone()),
                ("CALLS", app("delegate"), add.clone()),
                (
                    "CALLS",
                    model("function", "Ledger::throughThis"),
                    add.clone(),
                ),
                ("CALLS", app("singleton"), singleton_add.clone()),
                ("CALLS", app("nestedSingleton"), nested_run.clone()),
                ("CALLS", client("fromImport"), add.clone()),
                ("CONSTRUCTS", client("fromConstructor"), ledger.clone()),
                ("CALLS", client("fromConstructor"), add.clone()),
                ("CALLS", client("fromSingleton"), singleton_add.clone()),
                ("CALLS", client("fromNestedSingleton"), nested_run.clone()),
                ("CALLS", client("fromImportedFunction"), nested_run.clone()),
                (
                    "CALLS",
                    client("shadowedImport"),
                    client("shadowedImport::run"),
                ),
            ] {
                assert_eq!(
                    edge(kind, &from, &to),
                    profile != SyntaxOnly,
                    "{profile:?} {kind} {from} -> {to}"
                );
            }
            assert_eq!(
                edge("PARAM_TYPE", &app("passthrough"), &ledger),
                profile == Full
            );
            assert_eq!(
                edge("RETURNS_TYPE", &app("passthrough"), &ledger),
                profile == Full
            );
            assert!(!edge("CALLS", &app("ledgerDouble"), &report_add));
            assert!(!edge("CALLS", &app("delegate"), &singleton_add));
            assert!(!edge("CALLS", &app("unknown"), &add));
            assert!(!edge("CALLS", &client("shadowedImport"), &nested_run));
            assert!(!edge("CONSTRUCTS", &app("shadowed"), &ledger));
        }
    }
    Ok(())
}

#[test]
fn dart_links_calls_and_constructors_through_library_imports() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};

    let model_path = "lib/model/ledger.dart";
    let app_path = "lib/app.dart";
    let duplicate_path = "lib/other/ledger.dart";
    let (tmp, db) = project(&[
        (
            model_path,
            r#"class Ledger {
  int total = 0;
  Ledger();
  Ledger.seeded();
  int add(int amount) => total + amount;
  int throughThis(int amount) => this.add(amount);
  int _private() => total;
  static Ledger factory() => Ledger();
}
class Hidden {}
int top() => 1;
int localDouble(int amount) {
  final ledger = Ledger();
  return ledger.add(amount) * 2;
}
"#,
        ),
        (
            app_path,
            r#"import 'model/ledger.dart' as book show Ledger, top;
import 'other/ledger.dart' hide Hidden;
import 'model/ledger.dart' show Hidden, Ledger show Hidden;

int constructorCall() {
  final ledger = book.Ledger.seeded();
  return ledger.add(1);
}
int constOrNew() => (new book.Ledger.seeded()).add(2);
int delegated({required book.Ledger? ledger}) => ledger?.add(3) ?? 0;
book.Ledger passthrough(book.Ledger ledger) => ledger;
int importedFunction() => book.top();
int unprefixed() => Ledger().add(4);
int shadowed(dynamic Function() Ledger) {
  final ledger = Ledger();
  return ledger.add(5);
}
int staticFactory() {
  final ledger = book.Ledger.factory();
  return ledger.add(7);
}
int privacy(book.Ledger ledger) => ledger._private();
Object hidden() => Hidden();
Object omitted() => book.Hidden();

void helper() {}
void consume(Function callback) {}
void loopCall() {
  for (var i = 0; i < 1; i++) { helper(); }
}
void loopTyped(List<book.Ledger> ledgers) {
  for (final book.Ledger ledger in ledgers) { ledger.add(5); }
}
void closureTyped(book.Ledger ledger) {
  consume(() { ledger.add(6); });
}
void closureShadow() {
  consume((void Function() helper) { helper(); });
}
void catchCall() {
  try { throw 1; } catch (error) { helper(); }
}
void catchShadow() {
  try { throw 1; } catch (helper) { helper(); }
}
"#,
        ),
        (
            duplicate_path,
            r#"class Ledger {
  int add(int amount) => -amount;
}
class Hidden {}
"#,
        ),
        (
            "lib/unrelated/ledger.dart",
            "class Ledger { int add(int amount) => amount; }",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let symbol = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let model = |kind, name| symbol(model_path, kind, name);
    let app = |name| symbol(app_path, "function", name);
    let ledger = model("type", "Ledger");
    let add = model("function", "Ledger::add");
    let constructor = model("constructor", "Ledger::seeded");
    let other_add = symbol(duplicate_path, "function", "Ledger::add");
    let total = model("field", "Ledger::total");
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "dart")
    );
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            for id in [&ledger, &add, &constructor, &total, &app("constructorCall")] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id.as_str() && row["language"] == "dart"),
                    "{profile:?} missing {id}"
                );
            }
            assert!(edge("CONTAINS", &ledger, &add));
            assert!(edge("CONTAINS", &ledger, &constructor));
            assert!(edge("CONTAINS", &ledger, &total));
            for (kind, from, to) in [
                (
                    "IMPORTS",
                    format!("file:{app_path}"),
                    format!("file:{model_path}"),
                ),
                (
                    "CONSTRUCTS",
                    model("function", "localDouble"),
                    ledger.clone(),
                ),
                ("CALLS", model("function", "localDouble"), add.clone()),
                (
                    "CALLS",
                    model("function", "Ledger::throughThis"),
                    add.clone(),
                ),
                ("CONSTRUCTS", app("constructorCall"), ledger.clone()),
                ("CALLS", app("constructorCall"), add.clone()),
                ("CONSTRUCTS", app("constOrNew"), ledger.clone()),
                ("CALLS", app("constOrNew"), add.clone()),
                ("CALLS", app("delegated"), add.clone()),
                ("CALLS", app("importedFunction"), model("function", "top")),
                ("CALLS", app("unprefixed"), other_add.clone()),
                ("CONSTRUCTS", app("hidden"), model("type", "Hidden")),
                ("CALLS", app("loopCall"), app("helper")),
                ("CALLS", app("loopTyped"), add.clone()),
                ("CALLS", app("closureTyped"), add.clone()),
                ("CALLS", app("catchCall"), app("helper")),
                (
                    "CALLS",
                    app("staticFactory"),
                    model("function", "Ledger::factory"),
                ),
            ] {
                assert_eq!(
                    edge(kind, &from, &to),
                    profile != SyntaxOnly,
                    "{profile:?} {kind} {from} -> {to}"
                );
            }
            assert_eq!(
                edge("PARAM_TYPE", &app("passthrough"), &ledger),
                profile == Full
            );
            assert_eq!(
                edge("RETURNS_TYPE", &app("passthrough"), &ledger),
                profile == Full
            );
            assert!(!edge("CALLS", &app("constructorCall"), &other_add));
            assert!(!edge("CALLS", &app("shadowed"), &other_add));
            assert!(!edge("CALLS", &app("staticFactory"), &add));
            assert!(!edge("CALLS", &app("closureShadow"), &app("helper")));
            assert!(!edge("CALLS", &app("catchShadow"), &app("helper")));
            assert!(!edge("CONSTRUCTS", &app("staticFactory"), &ledger));
            assert!(
                !rows.iter().any(
                    |row| row["type"] == "CONSTRUCTS" && row["from_id"] == app("staticFactory")
                )
            );
            assert!(!edge(
                "CALLS",
                &app("privacy"),
                &model("function", "Ledger::_private")
            ));
            assert!(!edge(
                "CONSTRUCTS",
                &app("hidden"),
                &symbol(duplicate_path, "type", "Hidden")
            ));
            assert!(!edge(
                "CONSTRUCTS",
                &app("omitted"),
                &model("type", "Hidden")
            ));
        }
    }
    Ok(())
}

#[test]
fn zig_resolves_edges_through_types_and_explicit_module_paths() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};

    let ledger_path = "model/ledger.zig";
    let app_path = "app.zig";
    let other_path = "other/ledger.zig";
    let ledger_source = r#"const std = @import("std");

pub const Ledger = struct {
    total: i32,

    pub fn add(self: Ledger, amount: i32) i32 {
        return self.total + amount;
    }

    pub fn again(self: *const @This(), amount: i32) i32 {
        return self.add(amount);
    }

    fn hidden(self: Ledger) i32 { return self.total; }
};

pub fn ledgerDouble(amount: i32) i32 {
    const ledger = Ledger{ .total = 0 };
    return ledger.add(amount) * 2;
}

pub fn top(value: i32) i32 { return value; }
pub fn project(value: Ledger) i32 { return top(value.total); }
pub fn plain() i32 { return top(1); }
pub fn viaRoot(value: i32) i32 { return @This().top(value); }
"#;
    let (tmp, db) = project(&[
        (ledger_path, ledger_source),
        (other_path, ledger_source),
        (
            app_path,
            r#"const ledger = @import("model/ledger.zig");
const missing = @import("missing/ledger.zig");

pub fn delegated(value: *const ledger.Ledger) i32 { return value.add(1); }
pub fn typed(value: ledger.Ledger) ledger.Ledger { return value; }
pub fn make() i32 {
    const value = ledger.Ledger{ .total = 0 };
    return value.add(1);
}
pub fn imported(amount: i32) i32 { return ledger.top(amount); }
pub fn direct(amount: i32) i32 { return @import("model/ledger.zig").top(amount); }
pub fn unknown(value: anytype) i32 { return value.add(1); }
pub fn hidden(value: ledger.Ledger) i32 { return value.hidden(); }
pub fn absent(amount: i32) i32 { return missing.top(amount); }
pub fn shadowed(ledger: anytype) i32 { return ledger.top(0); }
pub fn localModule(amount: i32) i32 {
    const local = @import("model/ledger.zig");
    return local.top(amount);
}
"#,
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let id = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let model = |kind, name| id(ledger_path, kind, name);
    let app = |name| id(app_path, "function", name);
    let ledger = model("type", "Ledger");
    let add = model("function", "Ledger::add");
    let again = model("function", "Ledger::again");
    let double = model("function", "ledgerDouble");
    let other_add = id(other_path, "function", "Ledger::add");
    let top = model("function", "top");
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "zig")
    );

    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            for symbol in [&ledger, &add, &double, &again] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == symbol.as_str() && row["language"] == "zig"),
                    "{profile:?} missing {symbol}"
                );
            }
            assert!(edge("DEFINES", &format!("file:{ledger_path}"), &ledger));
            assert!(edge("CONTAINS", &ledger, &add));
            assert!(edge("CONTAINS", &ledger, &model("field", "Ledger::total")));
            for (from, to) in [
                (&double, &add),
                (&again, &add),
                (&model("function", "viaRoot"), &top),
                (&app("delegated"), &add),
                (&app("make"), &add),
                (&app("imported"), &top),
                (&app("direct"), &top),
                (&app("localModule"), &top),
            ] {
                assert_eq!(
                    edge("CALLS", from, to),
                    profile != SyntaxOnly,
                    "{profile:?} {from} -> {to}"
                );
            }
            for (kind, from, to) in [
                ("PARAM_TYPE", &add, &ledger),
                ("PARAM_TYPE", &again, &ledger),
                ("PARAM_TYPE", &app("typed"), &ledger),
                ("RETURNS_TYPE", &app("typed"), &ledger),
                ("USES_TYPE", &double, &ledger),
                ("USES_TYPE", &app("make"), &ledger),
                ("DATA_FLOWS", &model("function", "project"), &top),
                ("DATA_FLOWS", &app("direct"), &top),
            ] {
                assert_eq!(
                    edge(kind, from, to),
                    profile == Full,
                    "{profile:?} {kind} {from} -> {to}"
                );
            }
            assert!(!edge("DATA_FLOWS", &model("function", "plain"), &top));
            for (from, to) in [
                (&double, &other_add),
                (&app("delegated"), &other_add),
                (&app("unknown"), &add),
                (&app("absent"), &top),
                (&app("shadowed"), &top),
                (&app("hidden"), &model("function", "Ledger::hidden")),
            ] {
                assert!(
                    !edge("CALLS", from, to),
                    "{profile:?} false link {from} -> {to}"
                );
            }
            assert_eq!(
                edge(
                    "IMPORTS",
                    &format!("file:{app_path}"),
                    &format!("file:{ledger_path}")
                ),
                profile != SyntaxOnly,
            );
        }
    }
    Ok(())
}

#[test]
fn c_and_cpp_type_edges_belong_to_the_enclosing_definition() -> Result<()> {
    for path in ["ledger.c", "ledger.cpp"] {
        let cpp = path.ends_with(".cpp");
        let ty = if cpp { "Ledger" } else { "struct Ledger" };
        let source = format!(
            "struct Ledger {{ int total; }}; struct Other {{ int total; }};\n\
             int add({ty} *value, int amount) {{ return value->total + amount; }} int plain(void) {{ return 0; }}\n\
             int ledger_double(int amount) {{ {ty} value = {{0}}; int prototype(struct Other *); return add(&value, amount)*2; }}\n\
             {ty} *identity({ty} *value) {{ return value; }}\n"
        );
        let (tmp, db) = project(&[(path, &source)])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let id = |kind, name| format!("compound-v1:{path}:{kind}:{name}");
        let ledger = id("type", "Ledger");
        let other = id("type", "Other");
        let add = id("function", "add");
        let plain = id("function", "plain");
        let identity = id("function", "identity");
        let double = id("function", "ledger_double");
        for snapshot in [
            index.snapshot_ndjson()?,
            index.snapshot_revision_ndjson("HEAD")?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let edge = |kind: &str, from: &str, to: &str| {
                rows.iter()
                    .any(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            assert!(edge("PARAM_TYPE", &add, &ledger), "{path}");
            assert!(edge("USES_TYPE", &add, &ledger), "{path}");
            assert!(edge("USES_TYPE", &double, &ledger), "{path}");
            assert!(edge("RETURNS_TYPE", &identity, &ledger), "{path}");
            assert!(!edge("USES_TYPE", &plain, &ledger), "{path}");
            assert!(!edge("PARAM_TYPE", &double, &other), "{path}");
        }
    }
    Ok(())
}

#[test]
fn clojure_dialects_and_r_resolve_only_unshadowed_local_calls() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    let clj = r#"(ns demo.books)
(defrecord Book [title])
(defn- available? [book] (:title book))
(defn check [book] (available? book))
(defn shadow [available?] (available? 1))
(defn local [] (let [available? identity] (available? 2)))
(defn data [] '(available? 3) #_(available? 4) (comment (available? 5)) (other/available? 6))
(defn recursive [] (fn available? [] (available?)))
(defn local-fn [] (letfn [(helper [] (available? 1))] (helper)))
(defn local-param [] (letfn [(helper [available?] (available? 1))] (helper identity)))
(defmulti describe :kind)
(defmethod describe :a [value] (available? value))
(defmethod describe :b [value] value)
(defn dispatch [value] (describe value))
#_(defn ignored [] nil)
"#;
    let r = r#"available.book <- function(book) book$title
check = function(book) available.book(book)
shadow <- function(available.book) available.book(1)
local <- function() { available.book <- identity; available.book(2) }
data <- function() {
    quote(available.book(3))
    obj$available.book(4)
    pkg::available.book(5)
    base::quote(available.book(6))
    base :: expression(available.book(7))
}
(function(book) available.book(book)) -> from_right
"#;
    let (tmp, db) = project(&[
        ("model.clj", clj),
        ("model.cljs", clj),
        ("shared.cljc", clj),
        ("model.R", r),
        ("second.r", r),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let languages = CodeIndex::capabilities().semantic_languages;
    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            for (path, language) in [
                ("model.clj", "clojure"),
                ("model.cljs", "clojurescript"),
                ("shared.cljc", "clojure"),
                ("model.R", "r"),
                ("second.r", "r"),
            ] {
                assert!(languages.iter().any(|s| s == language));
                let id = |name: &str| format!("compound-v1:{path}:function:{name}");
                let target = id(if language == "r" {
                    "available.book"
                } else {
                    "available?"
                });
                let symbol = |key: &str| {
                    rows.iter()
                        .any(|row| row["id"] == key && row["language"] == language)
                };
                assert!(symbol(&target), "{profile:?} {target}");
                assert!(symbol(&id("check")));
                if language != "r" {
                    assert!(symbol(&format!("compound-v1:{path}:type:Book")));
                    assert!(!symbol(&id("ignored")));
                }
                let links = |from: &str| {
                    rows.iter().any(|row| {
                        row["type"] == "CALLS"
                            && row["from_id"] == id(from)
                            && row["to_id"] == target
                    })
                };
                assert_eq!(links("check"), profile != SyntaxOnly, "{profile:?} {path}");
                if language != "r" {
                    assert!(symbol(&id("describe::[:a]")));
                    assert!(symbol(&id("describe::[:b]")));
                    assert_eq!(links("describe::[:a]"), profile != SyntaxOnly);
                    assert_eq!(links("local-fn"), profile != SyntaxOnly);
                    assert!(!links("local-param"));
                    assert!(!links("recursive"));
                    assert_eq!(
                        rows.iter().any(|row| {
                            row["type"] == "CALLS"
                                && row["from_id"] == id("dispatch")
                                && row["to_id"] == id("describe")
                        }),
                        profile != SyntaxOnly
                    );
                }
                if language == "r" {
                    assert!(symbol(&id("from_right")));
                    assert_eq!(links("from_right"), profile != SyntaxOnly);
                }
                for name in ["local", "shadow", "data"] {
                    assert!(symbol(&id(name)));
                    assert!(!links(name), "{profile:?} {path} {name}");
                }
            }
        }
    }
    Ok(())
}

#[test]
fn objc_joins_declarations_and_implementations_in_both_snapshots() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[(
        "Ledger.m",
        r#"@interface Ledger : NSObject
@property (nonatomic) int total;
- (int)add:(int)amount;
- (int)add:(int)amount withTax:(int)tax;
+ (int)add:(int)amount;
@end

@implementation Ledger
- (int)add:(int)amount {
    return self.total + amount;
}
@end

@implementation Ledger (Reporting)
- (int)report { return 0; }
@end

int LedgerDouble(int amount) { return amount * 2; }
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for profile in [Full, Fast, SyntaxOnly] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let symbols = |qualified: &str| {
                rows.iter()
                    .filter(|row| row["record_type"] == "symbol" && row["qualified"] == qualified)
                    .collect::<Vec<_>>()
            };
            let ledger = symbols("Ledger");
            let category = symbols("Ledger(Reporting)");
            assert_eq!(ledger.len(), 1);
            assert_eq!(category.len(), 1);
            let methods = symbols("Ledger::add");
            assert_eq!(methods.len(), 3);
            assert_eq!(methods.iter().filter(|row| row["start"] == 9).count(), 1);
            assert_eq!(symbols("Ledger::total").len(), 1);
            assert_eq!(symbols("LedgerDouble").len(), 1);
            for (owner, members) in [
                (ledger[0], methods),
                (ledger[0], symbols("Ledger::total")),
                (category[0], symbols("Ledger(Reporting)::report")),
            ] {
                assert_eq!(owner["language"], "objc");
                assert!(!members.is_empty());
                for member in members {
                    assert!(
                        rows.iter().any(|row| {
                            row["type"] == "CONTAINS"
                                && row["from_id"] == owner["id"]
                                && row["to_id"] == member["id"]
                        }),
                        "missing CONTAINS relation for {member:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn indirect_declarations_keep_source_ranges_without_duplicate_owners() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "app.js",
            r#"exports.decode = function (payload) {
  return parse(payload);
};
api.encode = data => pack(data);
defineGetter(api, 'active', function () { return ready(); });
exports.original = function declared() { return true; };
"#,
        ),
        (
            "test/app.js",
            r#"describe("api", () => {
  it("accepts data", function () {
    expect(decode(input)).toEqual(value);
  });
  test("skips empty", () => check());
  it("password=do-not-index", () => {});
  it(dynamicName, () => {});
});
"#,
        ),
        (
            "defaults.py",
            "MAX_ATTEMPTS = 3\ncurrent = 2\ndef run():\n    LOCAL_ONLY = 4\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for name in ["decode", "encode", "active", "declared"] {
        assert_symbol(&index, name, "app.js")?;
    }
    assert_symbol(&index, "MAX_ATTEMPTS", "defaults.py")?;
    let rows: i64 = db.query_row(
        "SELECT COUNT(*) FROM code_symbol WHERE name IN
        ('original','LOCAL_ONLY','current','dynamicName') OR name LIKE '%do-not-index%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(rows, 0);
    let tests: i64 = db.query_row(
        "SELECT COUNT(*) FROM code_symbol WHERE is_test",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(tests, 2);
    let body: String = db.query_row(
        "SELECT c.body FROM code_chunk c JOIN code_symbol s ON c.symbol=s.id
         WHERE s.name='accepts data' AND c.first_line=2 AND c.last_line=4",
        [],
        |row| row.get(0),
    )?;
    assert!(body.contains("expect(decode(input)).toEqual(value)"));
    assert_eq!(index.refresh()?.updated, 0);
    Ok(())
}
