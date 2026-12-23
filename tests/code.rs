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

#[test]
fn late_matches_keep_definition_and_chunk_coordinates() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let mut body = String::from("// doc above the definition\nfn large() {\n");
    for n in 0..800 {
        body.push_str(&format!("    update_buffer({n});\n"));
    }
    body.push_str("    finish_payload();\n}\n");
    body.push_str(&format!(
        "fn wide() {{ let s = \"{}最后线索\"; }}\n",
        "字".repeat(2420)
    ));
    fs::write(root.join("large.rs"), body)?;
    git(&root, &["add", "large.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let report = index.refresh()?;
    assert!(report.chunks > report.symbols);
    assert_eq!(report.symbols, 2);
    let hits = index.search("finish_payload", 5, false, &[])?.hits;
    assert_eq!(hits.len(), 1);
    let h = &hits[0];
    assert_eq!((h.location.start, h.location.end), (2, 804));
    assert!(h.snippet.contains("finish_payload"));
    assert!(h.snippet_start > 760 && h.snippet_start <= 803 && h.snippet_end >= 803);
    let wide = &index.search("最后线索", 5, false, &[])?.hits[0];
    assert!(wide.snippet.contains("最后线索"));
    assert_eq!((wide.snippet_start, wide.snippet_end), (805, 805));
    assert_eq!(index.refresh()?.chunks, report.chunks);
    Ok(())
}

#[test]
fn expansion_is_one_hop_and_relinks_unchanged_callers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("source.rs"),
        "fn entry(){ orchid(); }\nfn orchid(){\n    next();\n}\n",
    )?;
    fs::write(
        root.join("worker.rs"),
        "fn next(){ finish(); }\nfn finish(){ next(); }",
    )?;
    git(&root, &["add", "source.rs", "worker.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let direct = engine.code_index().with_expansion(false);
    assert_eq!(index.refresh()?.linked_calls, 4);
    let initial = direct.search("orchid", 8, false, &[])?;
    assert!(initial.hits.iter().all(|h| h.location.name != "next"));
    let expanded = index.search("orchid", 8, false, &[])?;
    let first = &expanded.hits[0];
    assert_eq!(first.location.name, "orchid");
    assert_eq!(first.callers[0].name, "entry");
    assert_eq!(first.callees[0].name, "next");
    assert_eq!(first.callees[0].call_line, Some(3));
    let via = expanded
        .hits
        .iter()
        .find(|h| h.location.name == "next")
        .unwrap()
        .expanded_from
        .as_ref()
        .unwrap();
    assert_eq!(
        (via.name.as_str(), via.direction, via.call_line),
        ("orchid", "callee", 3)
    );
    assert!(expanded.hits.iter().all(|h| h.location.name != "finish"));
    fs::write(root.join("worker.rs"), "fn other(){}")?;
    let stale = index.search("orchid", 8, false, &[])?;
    assert_eq!(stale.stale, ["worker.rs"]);
    assert!(stale.hits[0].callees.is_empty());
    assert_eq!(index.refresh()?.linked_calls, 1);
    fs::write(root.join("worker.rs"), "fn next(){}")?;
    let refreshed = index.refresh()?;
    assert_eq!(
        (refreshed.updated, refreshed.reused, refreshed.linked_calls),
        (1, 1, 2)
    );
    assert_eq!(
        index.search("orchid", 8, false, &[])?.hits[0].callees[0].name,
        "next"
    );
    Ok(())
}

#[test]
fn ambiguous_receivers_do_not_connect_unrelated_definitions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("service.rs"),
        "impl Left {fn visit(&self){self.save();} fn save(&self){}}\nimpl Right {fn save(&self){}}\nfn guess(x: T){x.save();}",
    )?;
    fs::write(
        root.join("entry.py"),
        "def visit():\n    save()\ndef save():\n    pass\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let matches = index.search("Left::visit", 5, false, &[])?;
    let left = &matches.hits[0];
    assert_eq!(left.callees.len(), 1);
    assert_eq!(left.callees[0].name, "Left::save");
    assert!(
        index.search("guess", 5, false, &[])?.hits[0]
            .callees
            .is_empty()
    );
    assert!(
        index.search("Right::save", 5, false, &[])?.hits[0]
            .callers
            .is_empty()
    );
    // The Python definition in the same project must never resolve a Rust call.
    assert_eq!(
        index.search("Left::save", 5, false, &[])?.hits[0]
            .callers
            .len(),
        1
    );
    Ok(())
}

#[test]
fn identifier_spelling_and_nested_scopes_are_preserved() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("entry.py"),
        "def zipstream():\n    def run():\n        pass\n    run()\ndef other():\n    subprocess.run()\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.linked_calls, 1);
    let result = index.search("如何解析 ZipStream 数据？", 5, false, &[])?;
    let first = &result.hits[0];
    assert_eq!(first.identifier.as_deref(), Some("zipstream"));
    assert_eq!(first.callees[0].name, "zipstream::run");
    assert_eq!(first.callees[0].call_line, Some(4));
    assert!(
        index.search("other", 5, false, &[])?.hits[0]
            .callees
            .is_empty()
    );
    Ok(())
}

#[test]
fn rust_modules_aliases_and_qualified_calls_respect_crate_roots() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir_all(root.join("a/src/io"))?;
    fs::create_dir_all(root.join("b/src"))?;
    fs::write(root.join("a/src/lib.rs"), "mod io; mod pool;")?;
    fs::write(
        root.join("a/src/pool.rs"),
        "pub fn send(){} pub fn close(){} pub struct Job; impl Job {pub fn start(){}}",
    )?;
    fs::write(root.join("a/src/io/mod.rs"), "mod worker;")?;
    fs::write(
        root.join("a/src/io/worker.rs"),
        "use crate::{pool::{send as deliver, Job as Task}};\nuse super::super::pool as p;\nfn submit(){deliver(); Task::start(); p::close();}\nfn direct(){crate::pool::send();}\nfn local(){elsewhere();}",
    )?;
    fs::write(
        root.join("b/src/pool.rs"),
        "pub fn send(){} pub fn close(){} pub fn elsewhere(){}",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let report = index.refresh()?;
    let deps = index.dependencies("a/src/io/worker.rs")?;
    assert_eq!(deps.imports.len(), 3, "{deps:?}");
    assert_eq!(report.linked_imports, 6);
    assert_eq!(
        index.search("deliver", 5, false, &[])?.hits[0]
            .location
            .name,
        "send"
    );
    let matches = index.search("submit", 5, false, &[])?;
    let calls = &matches.hits[0].callees;
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls.iter().all(|c| c.path == "a/src/pool.rs"));
    assert!(calls.iter().any(|c| c.name == "Job::start"));
    assert_eq!(
        index.search("direct", 5, false, &[])?.hits[0].callees[0].path,
        "a/src/pool.rs"
    );
    assert!(
        index.search("local", 5, false, &[])?.hits[0]
            .callees
            .is_empty()
    );
    Ok(())
}

#[test]
fn rust_module_names_do_not_shadow_bare_calls() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir(root.join("src"))?;
    fs::write(
        root.join("src/main.rs"),
        "mod search;\nmod remote;\nuse remote::find as run_remote;\nmod run_remote;\nmod unrelated;\n\nfn entry() {\n    search();\n    search::helper();\n    run_remote();\n    run_remote::helper();\n}\nfn search() {}\nfn missing() { unrelated(); }\n",
    )?;
    fs::write(root.join("src/search.rs"), "pub fn helper() {}")?;
    fs::write(
        root.join("src/remote.rs"),
        "pub fn find() {} pub fn unrelated() {}",
    )?;
    fs::write(root.join("src/run_remote.rs"), "pub fn helper() {}")?;
    fs::write(root.join("src/unrelated.rs"), "")?;
    git(&root, &["add", "."]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let expected = [
        (8, "compound-v1:src/main.rs:function:search"),
        (9, "compound-v1:src/search.rs:function:helper"),
        (10, "compound-v1:src/remote.rs:function:find"),
        (11, "compound-v1:src/run_remote.rs:function:helper"),
    ];
    let mut fast = Vec::new();
    index.write_ndjson_snapshot(Some("HEAD"), memora::code::IndexProfile::Fast, &mut fast)?;
    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
        String::from_utf8(fast)?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<Vec<serde_json::Value>>>()?;
        let mut edges = records
            .iter()
            .filter(|record| {
                record["type"] == "CALLS"
                    && record["from_id"] == "compound-v1:src/main.rs:function:entry"
            })
            .map(|record| {
                (
                    record["line"].as_u64().unwrap(),
                    record["to_id"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        edges.sort_unstable();
        assert_eq!(edges, expected);
        assert!(!records.iter().any(|record| record["type"] == "CALLS"
            && record["from_id"] == "compound-v1:src/main.rs:function:missing"));
    }
    Ok(())
}

#[test]
fn js_imports_relink_without_falling_back_to_namesakes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir_all(root.join("api"))?;
    fs::create_dir_all(root.join("ui"))?;
    fs::write(
        root.join("ui/view.tsx"),
        "import init, { load as fetchData } from '../api';\nimport * as core from '../api';\nimport { remote } from 'third-party';\nfunction render(){init();fetchData();core.load();remote();}",
    )?;
    let module = "export default function prepare(){} export function load(){}";
    fs::write(root.join("api/index.ts"), module)?;
    fs::write(
        root.join("wrong.ts"),
        "function load(){} function fetchData(){} function remote(){}",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let report = index.refresh()?;
    assert_eq!(report.linked_calls, 3);
    let deps = index.dependencies("api/index.ts")?;
    assert_eq!(deps.imported_by.len(), 3, "{deps:?}");
    let result = index.search("render", 5, false, &[])?;
    let calls = &result.hits[0].callees;
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.path == "api/index.ts"));
    fs::remove_file(root.join("api/index.ts"))?;
    assert_eq!(index.dependencies("ui/view.tsx")?.stale, ["api/index.ts"]);
    assert_eq!(index.refresh()?.linked_calls, 0);
    assert!(
        index.search("render", 5, false, &[])?.hits[0]
            .callees
            .is_empty()
    );
    fs::write(root.join("api.ts"), module)?;
    git(&root, &["add", "api.ts"]);
    let r = index.refresh()?;
    assert_eq!((r.updated, r.reused, r.linked_calls), (1, 2, 3));
    assert_eq!(
        index.dependencies("ui/view.tsx")?.imports[0].target,
        "api.ts"
    );
    Ok(())
}

#[test]
fn python_relative_and_absolute_dependencies_do_not_escape_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir_all(root.join("pkg/views"))?;
    fs::write(
        root.join("pkg/views/main.py"),
        "from ..helpers import dump as emit\nimport pkg.helpers as h\nimport pkg.helpers\nfrom ....outside import missing\ndef show():\n    emit()\n    h.dump()\n    pkg.helpers.dump()\n    missing()\n",
    )?;
    fs::write(root.join("pkg/helpers.py"), "def dump(): pass\n")?;
    fs::write(
        root.join("outside.py"),
        "def dump(): pass\ndef missing(): pass\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let r = index.refresh()?;
    assert_eq!((r.linked_calls, r.linked_imports), (3, 3));
    let deps = index.dependencies("pkg/helpers.py")?;
    assert_eq!(deps.imported_by[0].local, "emit");
    assert_eq!(deps.imported_by[1].line, 2);
    let result = index.search("show", 5, false, &[])?;
    assert_eq!(result.hits[0].callees.len(), 1);
    assert_eq!(result.hits[0].callees[0].path, "pkg/helpers.py");
    Ok(())
}

#[test]
fn rust_scoped_imports_distinguish_external_and_project_symbols() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("lib.rs"), "mod worker; mod jobs;")?;
    fs::write(
        root.join("worker.rs"),
        "use serde; use anyhow::Result; use crate::jobs::execute; fn process(){execute();}",
    )?;
    fs::write(root.join("jobs.rs"), "pub fn execute(){}")?;
    fs::write(root.join("another.rs"), "pub fn execute(){}")?;
    fs::write(root.join("serde.rs"), "pub fn local(){}")?;
    git(
        &root,
        &["add", "lib.rs", "worker.rs", "jobs.rs", "another.rs"],
    );
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let deps = index.dependencies("worker.rs")?;
    assert_eq!(deps.imports.len(), 1, "{deps:?}");
    assert_eq!(deps.imports[0].local, "execute");
    assert_eq!(deps.imports[0].target, "jobs.rs");
    let result = index.search("process", 5, false, &[])?;
    assert_eq!(result.hits[0].callees[0].path, "jobs.rs");
    Ok(())
}

#[test]
fn rust_forwards_types_through_library_and_finds_separate_impls() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir_all(root.join("src/ui"))?;
    fs::write(
        root.join("src/lib.rs"),
        "mod ui; mod types; mod actions; pub use types::Client;",
    )?;
    fs::write(
        root.join("src/types.rs"),
        "pub struct Client; impl Client {pub fn open(){}}",
    )?;
    fs::write(
        root.join("src/actions.rs"),
        "use crate::types::Client; impl Client {pub fn submit(){}}",
    )?;
    fs::write(
        root.join("src/ui.rs"),
        "use crate::Client; use panel::View; mod panel; fn render(){Client::open(); Client::submit(); View::draw(); panel::View::close();}",
    )?;
    fs::write(
        root.join("src/ui/panel.rs"),
        "pub struct View; impl View {pub fn draw(){} pub fn close(){}}",
    )?;
    fs::write(
        root.join("src/panel.rs"),
        "pub struct View; impl View {pub fn draw(){} pub fn close(){}}",
    )?;
    fs::write(
        root.join("src/decoy.rs"),
        "pub struct Client; impl Client {pub fn open(){} pub fn submit(){}}",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let hits = index.search("render", 5, false, &[])?.hits;
    let submit = hits[0]
        .callees
        .iter()
        .find(|l| l.name == "Client::submit")
        .unwrap();
    assert_eq!(submit.resolution.as_deref(), Some("imported_impl"));
    fs::write(root.join("src/lib.rs"), "mod ui;")?;
    let stale = index.search("render", 5, false, &[])?;
    assert_eq!(stale.stale, ["src/lib.rs"]);
    assert_eq!(stale.hits[0].callees.len(), 2);
    assert!(
        stale.hits[0]
            .callees
            .iter()
            .all(|l| l.path == "src/ui/panel.rs")
    );
    let mut paths = hits[0]
        .callees
        .iter()
        .map(|l| l.path.as_str())
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(
        paths,
        [
            "src/actions.rs",
            "src/types.rs",
            "src/ui/panel.rs",
            "src/ui/panel.rs"
        ]
    );
    Ok(())
}

#[test]
fn imported_type_users_are_one_hop_evidence_even_without_calls() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("api.ts"),
        "export interface Envelope { id: number }",
    )?;
    fs::write(
        root.join("decode.ts"),
        "import type { Envelope as Packet } from './api';\nexport function decode(value: Packet) { return value.id; }\nfunction unrelated(value: PacketSize) { return 1; }",
    )?;
    fs::write(
        root.join("next.ts"),
        "import {decode} from './decode';\nfunction pipeline(x: any){ return decode(x); }",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let direct = engine.code_index().with_expansion(false);
    assert!(
        direct
            .search("Envelope", 10, false, &[])?
            .hits
            .iter()
            .all(|h| h.location.path == "api.ts")
    );
    let expanded = index.search("Envelope", 10, false, &[])?;
    assert_eq!(expanded.hits[0].location.name, "Envelope");
    let users = expanded
        .hits
        .iter()
        .filter_map(|h| {
            h.imported_from
                .as_ref()
                .map(|edge| (&h.location.name, edge))
        })
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 1, "{expanded:?}");
    let (name, edge) = users[0];
    assert_eq!(name, "decode");
    assert_eq!(
        (
            edge.source.as_str(),
            edge.line,
            edge.local.as_str(),
            edge.original.as_str(),
            edge.target.as_str()
        ),
        ("decode.ts", 1, "Packet", "Envelope", "api.ts")
    );
    assert!(expanded.hits.iter().all(|h| h.location.path != "next.ts"));
    fs::write(
        root.join("decode.ts"),
        "export function decode(){return 42;}",
    )?;
    let stale = index.search("Envelope", 10, false, &[])?;
    assert_eq!(stale.stale, ["decode.ts"]);
    assert_eq!(stale.hits[0].location.name, "Envelope");
    assert!(
        stale
            .hits
            .iter()
            .all(|hit| { hit.location.path == "api.ts" && hit.imported_from.is_none() }),
        "{stale:?}"
    );
    index.refresh()?;
    assert!(index.dependencies("api.ts")?.imported_by.is_empty());
    Ok(())
}

#[test]
fn joint_file_and_symbol_ranking_respects_path_and_preserves_exact_hits() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for dir in ["server", "client"] {
        fs::create_dir(root.join(dir))?;
        fs::write(
            root.join(dir).join("codec.py"),
            "def parse():\n    return 1\n\ndef write_record():\n    return 0\n",
        )?;
    }
    fs::write(
        root.join("writer.py"),
        "def write_record():\n    return 1\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let hits = index
        .search("write_record in server/codec.py", 4, false, &[])?
        .hits;
    assert_eq!(hits[0].location.path, "server/codec.py", "{hits:?}");
    assert_eq!(hits[0].location.name, "write_record");
    assert_eq!(
        index
            .search("write_record", 4, false, &[])?
            .hits
            .iter()
            .take(3)
            .filter(|h| h.location.name == "write_record")
            .count(),
        3
    );
    Ok(())
}

#[test]
fn passage_matches_recover_unit_expressions_and_preserve_the_matching_chunk() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let mut src = String::from("def validate(payload):\n");
    for _ in 0..140 {
        src.push_str("    inspect(payload)\n");
    }
    src.push_str("    return len(payload) < 48 * 1024 * 1024\n");
    fs::write(root.join("upload.py"), src)?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let hits = index.search("48MiB", 1, false, &[])?.hits;
    assert_eq!(hits.len(), 1);
    assert!(hits[0].lexical_rank.is_none());
    assert!(hits[0].snippet.contains("48 * 1024 * 1024"));
    assert!(hits[0].snippet_start > 1);
    Ok(())
}

#[test]
fn import_expansion_requires_an_unambiguous_binding_and_qualified_namespace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("orders.py"), "class Receipt:\n    pass\n")?;
    fs::write(root.join("other.py"), "class Bill:\n    pass\n")?;
    fs::write(
        root.join("printout.py"),
        "import orders as api\ndef render(x: api.Receipt):\n    return x\ndef wrong(x: other_api.Receipt):\n    return x\n",
    )?;
    fs::write(
        root.join("collision.py"),
        "from orders import Receipt as Data\nfrom other import Bill as Data\ndef ambiguous(x: Data):\n    return x\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let results = index.search("Receipt", 10, false, &[])?;
    let users = results
        .hits
        .iter()
        .filter(|h| h.imported_from.is_some())
        .map(|h| h.location.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(users, ["render"]);
    fs::remove_file(root.join("orders.py"))?;
    let stale = index.search("Receipt", 10, false, &[])?;
    assert!(stale.hits.iter().all(|h| h.imported_from.is_none()));
    Ok(())
}

#[test]
fn purpose_and_ancestor_summaries_follow_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let dir = root.join("src/mail");
    fs::create_dir_all(&dir)?;
    let path = dir.join("queue.rs");
    fs::write(
        &path,
        "/// Dispatch queued mail.\nfn deliver_now() { flush_queue(); }\n",
    )?;
    git(&root, &["add", "src"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.modules, 3);
    let report = index.refresh()?;
    assert_eq!((report.modules, report.reused), (3, 1));
    assert!(
        index.search("deliver_now", 5, false, &[])?.hits[0]
            .purpose
            .is_none()
    );
    let modules = engine.code_index().with_modules(true);
    let search = |q| modules.search(q, 5, false, &[]);
    let hits = search("deliver_now")?.hits;
    let purpose = hits[0].purpose.as_deref().unwrap();
    assert!(purpose.contains("Dispatch queued mail"));
    assert!(purpose.contains("flush"));
    assert!(!hits[0].snippet.contains("Dispatch"));
    fs::write(&path, "fn replace() { retry(); }")?;
    assert!(search("deliver_now")?.hits.is_empty());
    assert_eq!(index.refresh()?.modules, 3);
    assert!(search("flush")?.hits.is_empty());
    assert!(
        search("replace")?.hits[0]
            .purpose
            .as_deref()
            .unwrap()
            .contains("retry")
    );
    fs::remove_file(path)?;
    assert_eq!(index.refresh()?.modules, 0);
    Ok(())
}

#[test]
fn late_neighbors_and_test_callers_compete_before_truncation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let mut src = String::from("fn engine_core(){worker();}\nfn worker(){}\n");
    for i in 0..12 {
        src.push_str(&format!("fn ordinary_{i}(){{engine_core();}}\n"));
    }
    src.push_str(
        "#[test]\nfn scenario(){engine_core();engine_core();}\nfn special_route(){engine_core();}",
    );
    fs::write(root.join("code.rs"), src)?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let query = |q| index.search(q, 30, false, &[]);
    let tests = query("哪些测试覆盖 engine_core？")?;
    let anchor = tests
        .hits
        .iter()
        .find(|h| h.location.name == "engine_core")
        .unwrap();
    assert_eq!(anchor.callers.len(), 8);
    assert_eq!(anchor.callers[0].name, "scenario");
    assert_eq!(
        anchor
            .callers
            .iter()
            .filter(|h| h.name == "scenario")
            .count(),
        1
    );
    let routes = query("Which special_route calls engine_core?")?;
    let anchor = routes
        .hits
        .iter()
        .find(|h| h.location.name == "engine_core")
        .unwrap();
    assert_eq!(anchor.callers[0].name, "special_route");
    let via = |q| {
        query(q)
            .unwrap()
            .hits
            .into_iter()
            .find(|h| h.location.name == "worker")
            .unwrap()
            .expanded_from
            .unwrap()
    };
    assert_eq!(via("在哪里实现 engine_core").resolution, "local_scope");
    let rank = |q| {
        query(q)
            .unwrap()
            .hits
            .iter()
            .position(|h| h.location.name == "worker")
            .unwrap()
    };
    assert!(rank("在哪里实现 engine_core") < rank("谁调用 engine_core"));
    assert!(rank("在哪里实现 engine_core") < rank("修改 engine_core 会影响哪些函数"));
    Ok(())
}

#[test]
fn confidence_controls_expansion_and_duplicate_sites_do_not_vote() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("entry.ts"),
        "import { direct } from './api';
function origin(obj) {
    obj.guess();
    local();
    local();
    direct();
    externalOnly();
}
function local(){}",
    )?;
    fs::write(
        root.join("api.ts"),
        "export function direct(){} class Service { guess(){} }",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let result = index.search("origin", 8, false, &[])?;
    let calls = &result.hits[0].callees;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].resolution.as_deref(), Some("explicit_import"));
    assert_eq!(calls[1].call_line, Some(4));
    assert_eq!(calls[2].resolution.as_deref(), Some("heuristic"));
    let via = result.hits[1..]
        .iter()
        .map(|h| h.expanded_from.as_ref().unwrap().confidence)
        .collect::<Vec<_>>();
    assert_eq!(via, [1., 0.9, 0.12]);
    let result = index.search("Who calls externalOnly()?", 8, false, &[])?;
    assert_eq!(result.hits[0].location.name, "origin");
    assert!(
        result.hits[0]
            .callees
            .iter()
            .all(|c| c.name != "externalOnly")
    );
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn cli_index_uses_wal_for_local_readers_and_respects_journal_opt_out() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("logic.rs"), "fn search_target() {}")?;
    git(&root, &["add", "logic.rs"]);
    let db = root.join("test.db");
    let index = |keep: bool| -> Result<()> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_memora"));
        cmd.arg("--db")
            .arg(&db)
            .arg("--project")
            .arg(&root)
            .arg("code-index");
        if keep {
            cmd.arg("--keep-journal-mode");
        }
        let output = cmd.output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    };
    index(true)?;
    let mode = || -> Result<String> {
        Ok(rusqlite::Connection::open(&db)?.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
    };
    assert_eq!(mode()?, "delete");
    index(false)?;
    assert_eq!(mode()?, "wal");
    // Hold a real snapshot across a second process committing an edit.
    let reader = rusqlite::Connection::open(&db)?;
    reader.execute_batch("BEGIN")?;
    let current = || {
        reader.query_row("SELECT name FROM code_symbol", [], |r| {
            r.get::<_, String>(0)
        })
    };
    assert_eq!(current()?, "search_target");
    fs::write(root.join("logic.rs"), "fn updated_target() {}")?;
    index(false)?;
    assert_eq!(current()?, "search_target");
    reader.execute_batch("COMMIT")?;
    assert_eq!(current()?, "updated_target");
    Ok(())
}

#[test]
fn exclusions_and_long_document_phrases_survive_retrieval() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("cache.py"),
        "cacheSize = 11\n\ndef cachePolicy(key):\n    return key\n",
    )?;
    fs::write(root.join("cache.rs"), "fn cachePolicy() {}\n")?;
    let phrase =
        "orchard river voyage wagon shell monarch glass dawn bridge torch vault pearl apple";
    let chinese = "任务记录应包含用户查询的完整来源和最终结果";
    fs::write(root.join("README.md"), format!("{phrase}\n{chinese}\n"))?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    for (q, path) in [
        ("查实现 cachePolicy，不要 Python", "cache.rs"),
        ("查实现 cachePolicy，不要 Rust", "cache.py"),
        ("Show cachePolicy without Rust", "cache.py"),
        ("Show cachePolicy without Python", "cache.rs"),
        ("Request\ndefault cacheSize", "cache.py"),
        (phrase, "README.md"),
        (phrase.rsplit_once(' ').unwrap().0, "README.md"),
        (chinese, "README.md"),
    ] {
        let result = index.search(q, 1, false, &[])?;
        assert_eq!(
            result.hits.first().map(|h| h.location.path.as_str()),
            Some(path),
            "{q}"
        );
    }
    fs::write(root.join("README.md"), "changed")?;
    assert!(index.search(phrase, 3, false, &[])?.hits.is_empty());
    Ok(())
}

#[test]
fn excluded_assignment_cannot_displace_a_visible_use() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("settings.py"), "cacheSize = 11\n")?;
    fs::write(
        root.join("reader.rs"),
        "fn quota() -> usize { cacheSize }\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    for (q, expected) in [
        ("Find cacheSize in reader.rs", "reader.rs"),
        ("Find cacheSize without Python", "reader.rs"),
        ("查看 cacheSize，不要 Python", "reader.rs"),
        ("Find cacheSize without Rust", "settings.py"),
    ] {
        for limit in [1, 5] {
            let hits = index.search(q, limit, false, &[])?.hits;
            assert_eq!(
                hits.first().map(|h| h.location.path.as_str()),
                Some(expected),
                "{q}"
            );
            assert!(hits.iter().all(|h| h.location.path == expected));
        }
    }
    Ok(())
}
