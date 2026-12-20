use anyhow::Result;
use memora_code::CodeIndex;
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

fn count_kind(db: &Connection, kind: &str) -> i64 {
    db.query_row("SELECT count(*) FROM code_rel WHERE kind=?", [kind], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn rust_persists_type_impl_field_and_test_edges() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
pub struct FileChange { pub path: String }
pub struct RiskScore { pub score: u32 }
pub trait Scorer { fn score(&self) -> RiskScore; }
pub struct Engine { pub last: RiskScore }
impl Scorer for Engine {
    fn score(&self) -> RiskScore { self.last }
}
pub fn score_risk(change: &FileChange) -> RiskScore {
    let _ = change.path;
    RiskScore { score: 1 }
}
#[test]
fn test_score_risk() {
    let change = FileChange { path: "a".into() };
    let _ = score_risk(&change);
}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(count_kind(&db, "USES_TYPE") >= 2, "type uses missing");
    assert!(count_kind(&db, "IMPLEMENTS") >= 1, "impl edge missing");
    assert!(count_kind(&db, "READS_FIELD") >= 1, "field reads missing");
    assert!(count_kind(&db, "TESTS") >= 1, "test edges missing");

    let impact = index.impact("score_risk", None, 2)?;
    assert!(
        impact
            .type_uses
            .iter()
            .any(|n| n.symbol.name == "FileChange" || n.symbol.name == "RiskScore"),
        "{impact:?}"
    );
    let types = index.impact("FileChange", None, 1)?;
    assert!(
        types
            .type_consumers
            .iter()
            .any(|n| n.symbol.name == "score_risk"),
        "{types:?}"
    );
    let neighbors = index.graph_neighbors("score_risk", None, "ALL", "out", 1)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|n| n.relation == "USES_TYPE"),
        "{neighbors:?}"
    );
    assert!(
        impact
            .type_uses
            .iter()
            .any(|n| n.symbol.name == "FileChange"),
        "{impact:?}"
    );
    assert!(
        impact
            .type_uses
            .iter()
            .any(|n| n.symbol.name == "RiskScore"),
        "{impact:?}"
    );
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("USES_TYPE"), "{snapshot}");
    assert!(snapshot.contains("relation_counts"), "{snapshot}");
    Ok(())
}

#[test]
fn neighbors_accept_every_persisted_relation() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "trait T {}\nstruct S;\nimpl T for S {}\nfn work(s: S) { let _ = s; }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    for relation in [
        "CALLS",
        "CONSTRUCTS",
        "ASYNC_CALLS",
        "IMPORTS",
        "USES_TYPE",
        "PARAM_TYPE",
        "RETURNS_TYPE",
        "IMPLEMENTS",
        "EXTENDS",
        "INHERITS",
        "OVERRIDES",
        "READS_FIELD",
        "WRITES_FIELD",
        "ACCESSES",
        "DATA_FLOWS",
        "HTTP_CALLS",
        "SIMILAR_TO",
        "TESTS",
        "ALL",
    ] {
        let result = index.graph_neighbors("S", None, relation, "both", 1)?;
        assert_eq!(result.definitions.len(), 1, "{relation}");
    }
    Ok(())
}

#[test]
fn derives_bounded_similar_to_edges_from_exact_body_hashes() -> Result<()> {
    let (tmp, db) = project(&[
        ("a.rs", "fn first() { let value = 1; let _ = value; }\n"),
        ("b.rs", "fn second() { let value = 1; let _ = value; }\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(count_kind(&db, "SIMILAR_TO") >= 2);
    let neighbors = index.graph_neighbors("first", None, "SIMILAR_TO", "out", 1)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|neighbor| neighbor.symbol.name == "second"),
        "{neighbors:?}"
    );
    let revision = memora_code::RevisionGraph::from_sources(
        "similar-revision",
        &[
            ("a.rs", "fn first() { let value = 1; let _ = value; }\n"),
            ("b.rs", "fn second() { let value = 1; let _ = value; }\n"),
        ],
    )?;
    assert!(
        revision
            .relations
            .iter()
            .any(|relation| relation.kind == "SIMILAR_TO"),
        "revision graph omitted SIMILAR_TO"
    );
    Ok(())
}

#[test]
fn full_graph_connects_near_clones_in_worktree_and_commit() -> Result<()> {
    let original = r#"
fn process_batch(input: Batch) -> Report {
    let settings = load_settings();
    let records = validate_records(input, &settings);
    let planned = plan_updates(records, settings.concurrency);
    let selected = filter_updates(planned, is_active);
    let result = execute_updates(selected);
    if result.requires_retry() {
        schedule_retry(result.failed_ids());
    }
    record_audit(result.summary());
    publish_report(result)
}
fn tiny() { 1; }
"#;
    let edited = original
        .replace("record_audit", "write_audit")
        .replace("fn tiny() { 1; }", "fn small() { 2; }");
    let (repo, db) = project(&[
        ("a.rs", original),
        ("b.rs", &edited),
        ("c.rs", "fn unrelated() { panic!(\"stop\"); }"),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let near_edges = |ndjson: &str| -> Result<Vec<serde_json::Value>> {
        let records: Vec<serde_json::Value> = ndjson
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?;
        Ok(records
            .into_iter()
            .filter(|record| record["resolution"] == "body_similarity")
            .collect())
    };
    let working = near_edges(&index.edges_ndjson(None, None, Some("SIMILAR_TO"))?)?;
    let committed =
        near_edges(&index.edges_revision_ndjson("HEAD", None, None, Some("SIMILAR_TO"))?)?;
    assert_eq!(working.len(), 2, "{working:?}");
    let projection = |entries: Vec<serde_json::Value>| {
        entries
            .into_iter()
            .map(|edge| {
                assert_eq!(edge["provenance"], "inferred");
                assert!(edge["confidence"].as_f64().unwrap() >= 0.82);
                assert!(
                    edge["from_id"]
                        .as_str()
                        .unwrap()
                        .ends_with(":process_batch")
                );
                assert!(edge["to_id"].as_str().unwrap().ends_with(":process_batch"));
                format!(
                    "{} {} {}",
                    edge["from_id"], edge["to_id"], edge["confidence"]
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(projection(working), projection(committed));
    assert!(
        near_edges(&index.snapshot_ndjson_profile(memora_code::IndexProfile::Fast)?)?.is_empty()
    );

    fs::write(root.join("b.rs"), "fn process_batch() { 4; }")?;
    index.refresh()?;
    assert!(near_edges(&index.edges_ndjson(None, None, Some("SIMILAR_TO"))?)?.is_empty());
    let committed_again = index.edges_revision_ndjson("HEAD", None, None, Some("SIMILAR_TO"))?;
    assert_eq!(near_edges(&committed_again)?.len(), 2);
    Ok(())
}

#[test]
fn empty_resource_files_have_no_chunks() -> Result<()> {
    let (tmp, db) = project(&[
        ("Dockerfile", ""),
        ("Chart.yaml", ""),
        ("kustomization.yaml", ""),
    ])?;
    let root = tmp.path().canonicalize()?;
    let report = CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    assert_eq!((report.symbols, report.chunks), (0, 0));
    Ok(())
}

#[test]
fn direct_return_flow_uses_the_resolved_call_and_caller_location() -> Result<()> {
    let caller = concat!(
        "mod producer;\n",
        "use crate::producer::compute;\n",
        "fn explicit() -> i32 { return (compute()); }\n",
        "fn tail() -> i32 { compute() }\n",
        "fn side_effect() { compute(); }\n",
        "fn wrapped() -> i32 { compute() + 1 }\n",
        "fn nested() { let closure = || { return compute(); }; }\n",
    );
    let (repo, db) = project(&[
        ("lib.rs", caller),
        ("producer.rs", "pub fn compute() -> i32 { 4 }"),
        ("other.rs", "pub fn compute() -> i32 { 9 }"),
        (
            "web.ts",
            "function read() { return 1; }\nconst arrow = () => read();\n",
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    let returns = |ndjson: &str| -> Result<_> {
        let records: Vec<serde_json::Value> = ndjson
            .lines()
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?;
        let mut edges = std::collections::BTreeSet::new();
        for edge in records
            .into_iter()
            .filter(|record| record["resolution"] == "return_flow")
        {
            assert_eq!(edge["type"], "DATA_FLOWS");
            assert_eq!(edge["provenance"], "inferred");
            assert_eq!(edge["evidence"][0]["kind"], "return_flow");
            edges.insert((
                edge["from_id"].as_str().unwrap().to_owned(),
                edge["to_id"].as_str().unwrap().to_owned(),
                edge["evidence"][0]["file_path"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                edge["evidence"][0]["start_line"].as_u64().unwrap(),
            ));
        }
        Ok(edges)
    };
    let working = returns(&index.edges_ndjson(None, None, Some("DATA_FLOWS"))?)?;
    let committed =
        returns(&index.edges_revision_ndjson("HEAD", None, None, Some("DATA_FLOWS"))?)?;
    assert_eq!(working, committed);
    assert_eq!(
        working,
        [
            (
                "producer.rs:function:compute",
                "lib.rs:function:explicit",
                "lib.rs",
                3
            ),
            (
                "producer.rs:function:compute",
                "lib.rs:function:tail",
                "lib.rs",
                4
            ),
            ("web.ts:function:read", "web.ts:function:arrow", "web.ts", 2),
        ]
        .map(|(from, to, path, line)| (
            format!("compound-v1:{from}"),
            format!("compound-v1:{to}"),
            path.to_owned(),
            line,
        ))
        .into_iter()
        .collect()
    );
    assert!(returns(&index.snapshot_ndjson_profile(memora_code::IndexProfile::Fast)?)?.is_empty());
    fs::write(
        root.join("lib.rs"),
        caller.replace("return (compute())", "return 0"),
    )?;
    index.refresh()?;
    assert_eq!(
        returns(&index.edges_ndjson(None, None, Some("DATA_FLOWS"))?)?.len(),
        2
    );
    Ok(())
}

#[test]
fn local_return_flow_joins_only_reaching_assignments_across_graph_formats() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use std::collections::BTreeSet;

    let ts = r#"function first() { return 1; }
function second() { return 2; }
function dead() { return 0; }
function branch(flag: boolean) {
    let value = dead();
    if (flag) { value = first(); } else { value = second(); }
    const copy = value;
    { const copy = dead(); }
    const nested = () => { return dead(); };
    return copy;
}
function overwrite() {
    let value = dead();
    value = first();
    return value;
}
function partial(flag: boolean) {
    let value = first();
    if (flag) { value = second(); }
    return value;
}
function terminated(flag: boolean) {
    let value = first();
    if (flag) { value = dead(); return 0; } else { value = second(); }
    return value;
    return dead();
}
function fallback(flag: boolean) {
    return flag ? (first() || second()) : missing();
}
function destructure() {
    const [value] = first();
    return value;
}
function update() {
    let value = dead();
    value++;
    return value;
}
function loopValue() {
    let value = dead();
    for (;;) { value = 0; break; }
    return value;
}
function objectValue() { return { value: 1 }; }
function projected() {
    const result = objectValue();
    return result.value;
}
function mutated() {
    const result = objectValue();
    const alias = result;
    alias.value = 0;
    return result.value;
}
"#;
    let py = r#"def first(): return 1
def second(): return 2
def dead(): return 0
def branch(flag):
    value = dead()
    if flag == 1:
        value = first()
    elif flag == 2:
        value = second()
    else:
        value = 0
    return value
def fallback(flag):
    return (first() or second()) if flag else 0
"#;
    let rs = r#"fn first() -> i32 { 1 }
fn second() -> i32 { 2 }
fn dead() -> i32 { 0 }
fn branch(flag: bool) -> i32 {
    let mut value = dead();
    if flag { value = first(); } else { value = second(); }
    let copy = value;
    { let copy = dead(); }
    copy
}
fn tail(flag: bool) -> i32 {
    if flag { first() } else { second() }
}
fn shadow() -> i32 {
    let value = dead();
    let value = 0;
    value
}
"#;
    let go = r#"package fixture
func first() int { return 1 }
func second() int { return 2 }
func dead() int { return 0 }
func branch(flag bool) int {
    var value = dead()
    if flag { value = first() } else { value = second() }
    { value := dead(); _ = value }
    return value
}
func initial() int {
    if value := first(); value > 0 { return value }
    return 0
}
"#;
    let (repo, db) = project(&[
        ("flow.ts", ts),
        ("main.py", py),
        ("lib.rs", rs),
        ("flow.go", go),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    type ReturnEdge = (String, String, String, u64);
    let edges = |ndjson: &str| -> Result<BTreeSet<ReturnEdge>> {
        let mut found = BTreeSet::new();
        for raw in ndjson.lines() {
            let row: serde_json::Value = serde_json::from_str(raw)?;
            if row["resolution"] == "return_flow" {
                let read = |key| row[key].as_str().unwrap().to_owned();
                let evidence = &row["evidence"][0];
                assert_eq!(row["provenance"], "inferred");
                assert_eq!(evidence["kind"], "return_flow");
                found.insert((
                    read("from_id"),
                    read("to_id"),
                    evidence["file_path"].as_str().unwrap().to_owned(),
                    evidence["start_line"].as_u64().unwrap(),
                ));
            }
        }
        Ok(found)
    };
    let expected = [
        ("flow.ts", "first", "branch", 6),
        ("flow.ts", "second", "branch", 6),
        ("flow.ts", "dead", "branch::nested", 9),
        ("flow.ts", "first", "overwrite", 14),
        ("flow.ts", "first", "partial", 18),
        ("flow.ts", "second", "partial", 19),
        ("flow.ts", "second", "terminated", 24),
        ("flow.ts", "first", "fallback", 29),
        ("flow.ts", "second", "fallback", 29),
        ("flow.ts", "first", "destructure", 32),
        ("flow.ts", "objectValue", "projected", 47),
        ("main.py", "first", "branch", 7),
        ("main.py", "second", "branch", 9),
        ("main.py", "first", "fallback", 14),
        ("main.py", "second", "fallback", 14),
        ("lib.rs", "first", "branch", 6),
        ("lib.rs", "second", "branch", 6),
        ("lib.rs", "first", "tail", 12),
        ("lib.rs", "second", "tail", 12),
        ("flow.go", "first", "branch", 7),
        ("flow.go", "second", "branch", 7),
        ("flow.go", "first", "initial", 12),
    ]
    .into_iter()
    .map(|(file, from, to, line)| {
        (
            format!("compound-v1:{file}:function:{from}"),
            format!("compound-v1:{file}:function:{to}"),
            file.to_owned(),
            line,
        )
    })
    .collect::<BTreeSet<_>>();
    assert_eq!(
        edges(&index.edges_ndjson(None, None, Some("DATA_FLOWS"))?)?,
        expected
    );
    assert_eq!(
        edges(&index.edges_revision_ndjson("HEAD", None, None, Some("DATA_FLOWS"))?)?,
        expected
    );
    for profile in [Fast, SyntaxOnly] {
        assert!(edges(&index.snapshot_ndjson_profile(profile)?)?.is_empty());
    }
    for revision in [None, Some("HEAD")] {
        let mut compact = Vec::new();
        index.write_compact_snapshot(revision, Full, &mut compact)?;
        let rows = std::str::from_utf8(&compact)?
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut dictionary = vec![""];
        let mut found = BTreeSet::new();
        for row in &rows {
            let lookup = |value: &serde_json::Value| dictionary[value.as_u64().unwrap() as usize];
            match row[0].as_str() {
                Some("d") => dictionary.extend(
                    row[2]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|value| value.as_str().unwrap()),
                ),
                Some("r")
                    if lookup(&row[3]) == "DATA_FLOWS"
                        && row[9][0][0]
                            .as_u64()
                            .is_some_and(|index| dictionary[index as usize] == "return_flow") =>
                {
                    let evidence = &row[9][0];
                    found.insert((
                        lookup(&row[1]).to_owned(),
                        lookup(&row[2]).to_owned(),
                        lookup(&evidence[1]).to_owned(),
                        evidence[2].as_u64().unwrap(),
                    ));
                }
                _ => {}
            }
        }
        assert_eq!(found, expected, "Compact revision {revision:?}");
    }
    Ok(())
}

#[test]
fn parameter_flow_uses_resolved_calls_and_tracks_container_arguments() -> Result<()> {
    let (repo, db) = project(&[
        (
            "client.ts",
            r#"import { consume as deliver } from './target';
import { consume as missing } from './missing';
function consume(value: unknown) {}
function inspect(value: unknown) {}
function normalize(value: unknown) { return {}; }
function ignore(value: unknown) {}
function run(input: { id: string }) {
    const alias = input.id;
    const payload = { id: alias, unrelated: false };
    deliver(payload);
    inspect([input.id, { alias }]);
    ignore(payload.unrelated);
    ignore(normalize(input));
    { const input = 'shadow'; ignore([input]); }
    missing(payload);
}
"#,
        ),
        ("target.ts", "export function consume(value: unknown) {}\n"),
        (
            "flow.py",
            "def sink(value): pass\ndef run(value: str):\n    payload = {'id': [value]}\n    sink(payload)\n",
        ),
        (
            "lib.rs",
            "fn sink(_: [i32; 1]) {}\nfn run(value: i32) {\n    let payload = [value];\n    sink(payload);\n}\n",
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut flows = Vec::new();
        for record in records
            .iter()
            .filter(|record| record["resolution"] == "argument_flow")
        {
            assert_eq!(record["type"], "DATA_FLOWS");
            assert_eq!(record["provenance"], "inferred");
            let evidence = &record["evidence"][0];
            assert_eq!(evidence["kind"], "argument_flow");
            assert_eq!(evidence["start_line"], record["line"]);
            flows.push((
                record["to_id"].as_str().unwrap(),
                evidence["file_path"].as_str().unwrap(),
                record["line"].as_u64().unwrap(),
            ));
        }
        flows.sort_unstable();
        assert_eq!(
            flows,
            [
                ("compound-v1:client.ts:function:inspect", "client.ts", 11),
                ("compound-v1:client.ts:function:normalize", "client.ts", 13),
                ("compound-v1:flow.py:function:sink", "flow.py", 4),
                ("compound-v1:lib.rs:function:sink", "lib.rs", 4),
                ("compound-v1:target.ts:function:consume", "client.ts", 10),
            ]
        );
    }
    Ok(())
}

#[test]
fn data_flow_resolves_static_container_projections() -> Result<()> {
    let (repo, db) = project(&[
        (
            "projections.ts",
            r#"function accept(value: unknown) {}
function reject(value: unknown) {}
function inside() { return 1; }
function sibling() { return 2; }
function forward(input: string, index: number, spread: object) {
    const payload = { nested: [0, { input }, sibling()] };
    const { nested: [, { input: chosen }] } = payload;
    accept(chosen);
    reject(payload.nested[index]);
    reject(payload.nested[0]);
    reject(payload.nested[1].other);
    reject({ input, ...spread }.input);
    reject({ input, ["input"]: 0 }.input);
}
function literal(input: string) {
    accept({ other: 0, items: [, input] }.items["1"]);
}
function modified(input: string) {
    const payload = { input };
    const alias = payload;
    alias.input = "replaced";
    reject(payload.input);
}
function result() {
    const payload = { nested: [inside(), sibling()] };
    return payload.nested[0];
}
"#,
        ),
        (
            "projections.py",
            r#"def accept(value): pass
def reject(value): pass
def inside(): return 1
def sibling(): return 2
def forward(value, index):
    payload = {"nested": [value, "sibling"]}
    chosen, other = payload["nested"]
    accept(chosen)
    reject(other)
    reject(payload["nested"][index])
def result():
    payload = {"one": inside(), "two": sibling()}
    return payload["one"]
def method():
    payload = {"keys": inside()}
    return payload.keys
"#,
        ),
        (
            "projections.rs",
            r#"fn accept(_: i32) {}
fn reject(_: i32) {}
fn inside() -> i32 { 1 }
fn sibling() -> i32 { 2 }
fn forward(value: i32, index: usize) {
    let payload = ([value, 0], 1);
    accept(payload.0[0]);
    reject(payload.0[1]);
    reject(payload.0[index]);
}
fn result() -> i32 {
    let payload = (inside(), sibling());
    payload.0
}
"#,
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut flows = Vec::new();
        for record in &records {
            if matches!(
                record["resolution"].as_str(),
                Some("argument_flow" | "return_flow")
            ) {
                let from = record["from_id"].as_str().unwrap();
                let to = record["to_id"].as_str().unwrap();
                let (_, path, _, name) = identifier_parts(from);
                let (_, _, _, target) = identifier_parts(to);
                flows.push((path, name, target));
            }
        }
        flows.sort_unstable();
        assert_eq!(
            flows,
            [
                ("projections.py", "forward", "accept"),
                ("projections.py", "inside", "result"),
                ("projections.rs", "forward", "accept"),
                ("projections.rs", "inside", "result"),
                ("projections.ts", "forward", "accept"),
                ("projections.ts", "inside", "result"),
                ("projections.ts", "literal", "accept"),
            ]
        );
    }
    Ok(())
}

fn identifier_parts(id: &str) -> (&str, &str, &str, &str) {
    let mut parts = id.splitn(4, ':');
    (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    )
}

#[test]
fn while_loop_return_flow_keeps_zero_and_multiple_iteration_paths() -> Result<()> {
    let (repo, db) = project(&[
        (
            "flow.ts",
            r#"function initial() { return 1; }
function load() { return 2; }
function shadowed() { return 3; }
function transfer(remaining: number) {
    let output = initial();
    let carried = output;
    while (remaining > 0) {
        output = carried;
        carried = load();
        { let output = shadowed(); }
        remaining--;
    }
    return output;
}
function fallback(flag: boolean, stop: boolean) {
    let output = initial();
    while (flag) {
        output = shadowed();
        if (stop) break;
        return load();
    }
    return output;
}
function skipped() {
    let output = initial();
    while (false) { output = shadowed(); }
    return output;
}
function neverExits() {
    while (true) { load(); }
    return shadowed();
}
"#,
        ),
        (
            "flow.py",
            "def initial(): return 1\ndef load(): return 2\ndef transfer(flag):\n    value = initial()\n    while flag:\n        value = load()\n        flag = False\n    return value\n",
        ),
        (
            "lib.rs",
            "fn initial() -> i32 { 1 }\nfn load() -> i32 { 2 }\nfn transfer(mut flag: bool) -> i32 {\n    let mut value = initial();\n    while flag { value = load(); flag = false; }\n    value\n}\n",
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut flows: Vec<_> = records
            .iter()
            .filter(|edge| edge["resolution"] == "return_flow")
            .map(|edge| {
                (
                    edge["from_id"].as_str().unwrap(),
                    edge["to_id"].as_str().unwrap(),
                )
            })
            .collect();
        flows.sort_unstable();
        assert_eq!(
            flows,
            [
                (
                    "compound-v1:flow.py:function:initial",
                    "compound-v1:flow.py:function:transfer"
                ),
                (
                    "compound-v1:flow.py:function:load",
                    "compound-v1:flow.py:function:transfer"
                ),
                (
                    "compound-v1:flow.ts:function:initial",
                    "compound-v1:flow.ts:function:fallback"
                ),
                (
                    "compound-v1:flow.ts:function:initial",
                    "compound-v1:flow.ts:function:skipped"
                ),
                (
                    "compound-v1:flow.ts:function:initial",
                    "compound-v1:flow.ts:function:transfer"
                ),
                (
                    "compound-v1:flow.ts:function:load",
                    "compound-v1:flow.ts:function:fallback"
                ),
                (
                    "compound-v1:flow.ts:function:load",
                    "compound-v1:flow.ts:function:transfer"
                ),
                (
                    "compound-v1:flow.ts:function:shadowed",
                    "compound-v1:flow.ts:function:fallback"
                ),
                (
                    "compound-v1:lib.rs:function:initial",
                    "compound-v1:lib.rs:function:transfer"
                ),
                (
                    "compound-v1:lib.rs:function:load",
                    "compound-v1:lib.rs:function:transfer"
                ),
            ]
        );
    }
    Ok(())
}

#[test]
fn while_loop_transfers_join_only_the_paths_that_reach_a_return() -> Result<()> {
    let (repo, db) = project(&[
        (
            "transfers.ts",
            r#"function initial() { return 1; }
function inner() { return 2; }
function exited() { return 3; }
function unreachable() { return 4; }
function nested() {
    let result = initial();
    while (true) {
        while (true) {
            result = inner();
            break;
        }
        { const result = unreachable(); }
        result = exited();
        break;
    }
    return result;
}
function endless() {
    while (true) {
        if (false) break;
        continue;
    }
    return unreachable();
}
function labelled(flag: boolean) {
    let result = initial();
    while (flag) {
        label: while (true) {
            result = inner();
            break label;
        }
        return exited();
    }
    return result;
}
"#,
        ),
        (
            "transfers.py",
            r#"def initial(): return 1
def restarted(): return 2
def exited(): return 3
def unreachable(): return 4
def transfer(keep, retry):
    result = initial()
    while keep:
        if retry:
            result = restarted()
            continue
        elif False:
            result = unreachable()
            break
        result = exited()
        break
    return result
"#,
        ),
        (
            "transfers.rs",
            r#"fn initial() -> i32 { 1 }
fn restarted() -> i32 { 2 }
fn exited() -> i32 { 3 }
fn transfer(flag: bool) -> i32 {
    let mut result = initial();
    while true {
        if flag {
            result = exited();
            break;
        }
        result = restarted();
        continue;
    }
    result
}
"#,
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut flows: Vec<_> = records
            .iter()
            .filter(|edge| edge["resolution"] == "return_flow")
            .map(|edge| {
                let (_, path, _, caller) = identifier_parts(edge["from_id"].as_str().unwrap());
                let (_, _, _, target) = identifier_parts(edge["to_id"].as_str().unwrap());
                (path, caller, target)
            })
            .collect();
        flows.sort_unstable();
        assert_eq!(
            flows,
            [
                ("transfers.py", "exited", "transfer"),
                ("transfers.py", "initial", "transfer"),
                ("transfers.py", "restarted", "transfer"),
                ("transfers.rs", "exited", "transfer"),
                ("transfers.ts", "exited", "labelled"),
                ("transfers.ts", "exited", "nested"),
            ]
        );
    }
    Ok(())
}

#[test]
fn awaited_return_flow_resolves_imports_in_both_graphs() -> Result<()> {
    let (repo, db) = project(&[
        (
            "flow.ts",
            concat!(
                "import { source as load } from './source';\n",
                "import { source as missing } from './missing';\n",
                "async function source() { return 'unrelated'; }\n",
                "async function passThrough() {\n",
                "    await source();\n",
                "    const result = await load();\n",
                "    return result;\n",
                "}\n",
                "async function unresolved() { return await missing(); }\n",
            ),
        ),
        (
            "source.ts",
            "export async function source() { return 'ok'; }",
        ),
        (
            "flow.py",
            "async def load(): return 1\nasync def run(): return await load()\n",
        ),
        (
            "lib.rs",
            "async fn load() -> i32 { 1 }\nasync fn run() -> i32 { load().await }\n",
        ),
    ])?;
    let root = repo.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for snapshot in [
        index.snapshot_ndjson()?,
        index.snapshot_revision_ndjson("HEAD")?,
    ] {
        let records = snapshot
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<serde_json::Result<Vec<_>>>()?;
        let mut flows: Vec<_> = records
            .iter()
            .filter(|edge| edge["resolution"] == "return_flow")
            .map(|edge| {
                (
                    edge["from_id"].as_str().unwrap(),
                    edge["to_id"].as_str().unwrap(),
                    edge["evidence"][0]["file_path"].as_str().unwrap(),
                    edge["evidence"][0]["start_line"].as_u64().unwrap(),
                )
            })
            .collect();
        flows.sort_unstable();
        assert_eq!(
            flows,
            [
                (
                    "compound-v1:flow.py:function:load",
                    "compound-v1:flow.py:function:run",
                    "flow.py",
                    2
                ),
                (
                    "compound-v1:lib.rs:function:load",
                    "compound-v1:lib.rs:function:run",
                    "lib.rs",
                    2
                ),
                (
                    "compound-v1:source.ts:function:source",
                    "compound-v1:flow.ts:function:passThrough",
                    "flow.ts",
                    6
                ),
            ]
        );
        assert!(records.iter().any(|edge| {
            edge["type"] == "ASYNC_CALLS"
                && edge["from_id"] == "compound-v1:flow.ts:function:passThrough"
                && edge["to_id"] == "compound-v1:source.ts:function:source"
        }));
        assert!(!records.iter().any(|edge| {
            edge["type"] == "CALLS"
                && edge["from_id"] == "compound-v1:flow.ts:function:passThrough"
                && edge["to_id"] == "compound-v1:source.ts:function:source"
        }));
    }

    fs::write(root.join("source.ts"), "export async function renamed() {}")?;
    index.refresh()?;
    let flows = index.edges_ndjson(None, None, Some("DATA_FLOWS"))?;
    assert!(!flows.contains("compound-v1:source.ts:function:source"));
    assert!(flows.contains("compound-v1:lib.rs:function:load"));
    Ok(())
}

#[test]
fn resource_chunks_survive_the_trigram_byte_limit() -> Result<()> {
    let header = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: example\ndata:\n  value: ";
    for bytes in [1099, 1100, 1101, 6143, 6144, 6145] {
        let body = format!("{header}{}", "x".repeat(bytes - header.len()));
        let (tmp, db) = project(&[("resource.yaml", &body)])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let report = index.refresh()?;
        assert_eq!(report.symbols, 1);
        assert_eq!(report.chunks > 1, bytes > 1100);
        let mut stmt =
            db.prepare("SELECT first_line,last_line,body FROM code_chunk ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut restored = String::new();
        let mut last = 1;
        while let Some(row) = rows.next()? {
            let first = row.get::<_, i64>(0)?;
            let text = row.get::<_, String>(2)?;
            assert!(text.chars().count() <= 1100);
            if first != last {
                assert_eq!(first, last + 1);
                restored.push('\n');
            }
            restored.push_str(&text);
            last = row.get(1)?;
            assert_eq!(last, first + text.matches('\n').count() as i64);
        }
        assert_eq!(restored, body);
        assert_eq!(index.refresh()?.updated, 0);
    }
    Ok(())
}

#[test]
fn resource_chunks_keep_unicode_lines_redacted_and_searchable() -> Result<()> {
    let value = "🌲".repeat(2201);
    let body = format!(
        "services:\n  api:\n    environment:\n      - VALUE={value}\n      - password=hiddenfixture\n    image: searchable_tail_image\n"
    );
    let (tmp, db) = project(&[("compose.yaml", &body)])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let mut stmt = db.prepare("SELECT first_line,last_line,body FROM code_chunk ORDER BY id")?;
    let mut rows = stmt.query([])?;
    let mut trees = 0;
    let mut redacted = false;
    while let Some(row) = rows.next()? {
        let text: String = row.get(2)?;
        assert!(text.len() <= 4400);
        assert!(!text.contains("hiddenfixture"));
        redacted |= text.contains("[redacted]");
        if text.contains('🌲') {
            assert!(row.get::<_, i64>(0)? <= 4 && row.get::<_, i64>(1)? >= 4);
            trees += text.matches('🌲').count();
        }
    }
    assert_eq!(trees, 2201);
    assert!(redacted);
    let result = index.search("\"searchable_tail_image\"", 4, false, &[])?;
    let hit = &result.hits[0];
    assert_eq!(hit.location.name, "compose.service.api");
    assert_eq!(hit.location.start, 2);
    assert!(hit.snippet.contains("searchable_tail_image"));
    assert!(!hit.snippet.contains("hiddenfixture"));
    Ok(())
}

#[test]
fn indexes_iac_resources_and_resolves_cross_file_dependencies() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "infra/main.tf",
            r#"resource "aws_s3_bucket" "data" {
  bucket = "example"
}

resource "aws_iam_role" "writer" {
  depends_on = [aws_s3_bucket.data]
}
"#,
        ),
        (
            "deploy/k8s.yaml",
            r#"apiVersion: v1
kind: ConfigMap
metadata:
  name: app-config
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: app
spec:
  template:
    spec:
      containers:
        - name: app
          envFrom:
            - configMapRef:
                name: app-config
"#,
        ),
        (
            "compose.yaml",
            "services:\n  api:\n    depends_on:\n      - db\n  db:\n    image: postgres:16\n",
        ),
        (
            "Dockerfile",
            "FROM rust:1.85 AS build\nWORKDIR /src\nCOPY . .\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    let resources: i64 = db.query_row(
        "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND s.kind='resource'",
        [root.to_str().unwrap()],
        |row| row.get(0),
    )?;
    assert!(resources >= 5, "resource symbols missing: {resources}");

    let terraform_target: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         WHERE r.kind='RESOURCE_DEPENDS_ON' AND s.name='writer'
           AND r.target IS NOT NULL AND r.resolution='resource_resolved'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(terraform_target, 1, "Terraform dependency was not resolved");

    let kubernetes = index.graph_neighbors(
        "app",
        Some("deploy/k8s.yaml"),
        "RESOURCE_DEPENDS_ON",
        "out",
        1,
    )?;
    assert!(
        kubernetes
            .neighbors
            .iter()
            .any(|neighbor| neighbor.symbol.name == "app-config"),
        "Kubernetes dependency missing: {kubernetes:?}"
    );

    let compose =
        index.graph_neighbors("api", Some("compose.yaml"), "RESOURCE_DEPENDS_ON", "out", 1)?;
    assert!(
        compose
            .neighbors
            .iter()
            .any(|neighbor| neighbor.symbol.name == "db"),
        "Compose dependency missing: {compose:?}"
    );

    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("terraform.resource.aws_s3_bucket.data"));
    assert!(snapshot.contains("dockerfile:Dockerfile"));
    let capabilities = memora_code::CodeIndex::capabilities();
    assert!(
        capabilities
            .semantic_languages
            .iter()
            .any(|language| language == "terraform")
    );
    assert!(
        capabilities
            .features
            .iter()
            .any(|feature| feature == "iac_resources")
    );

    let revision = memora_code::RevisionGraph::from_sources(
        "iac-revision",
        &[
            (
                "main.tf",
                "resource \"aws_s3_bucket\" \"data\" {}\nresource \"aws_iam_role\" \"writer\" { depends_on = [aws_s3_bucket.data] }\n",
            ),
            (
                "k8s.yaml",
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: app-config\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: app\nspec:\n  template:\n    spec:\n      containers:\n        - name: app\n          envFrom:\n            - configMapRef:\n                name: app-config\n",
            ),
        ],
    )?;
    assert!(revision.symbols.iter().any(|symbol| symbol.name == "app"));
    assert!(revision.relations.iter().any(|relation| {
        relation.kind == "RESOURCE_DEPENDS_ON"
            && relation.resolution == "resource_resolved"
            && relation.to_id.contains("app-config")
    }));
    Ok(())
}

#[test]
fn three_same_name_types_stay_unresolved() -> Result<()> {
    let (tmp, db) = project(&[
        ("a.rs", "pub struct Item;\n"),
        ("b.rs", "pub struct Item;\n"),
        ("c.rs", "pub struct Item;\n"),
        ("use.rs", "pub fn work(item: Item) { let _ = item; }\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let unresolved: i64 = db.query_row(
        "SELECT count(*) FROM code_rel WHERE kind='USES_TYPE' AND name='Item' AND target IS NULL",
        [],
        |r| r.get(0),
    )?;
    assert!(unresolved >= 1, "3-way Item tie was resolved");
    Ok(())
}

#[test]
fn tests_deletion_stays_inside_the_current_project() -> Result<()> {
    let (tmp_a, db) = project(&[(
        "lib.rs",
        "fn work() {}\n#[test]\nfn test_work() { work(); }\n",
    )])?;
    let root_a = tmp_a.path().canonicalize()?;
    let index_a = CodeIndex::new(&db, root_a.to_str().unwrap());
    index_a.refresh()?;
    let before: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file WHERE r.kind='TESTS' AND r.receiver='call' AND f.project=?",
        [root_a.to_str().unwrap()],
        |r| r.get(0),
    )?;
    assert!(before >= 1, "project A missing call TESTS");

    let tmp_b = tempfile::tempdir()?;
    let root_b = tmp_b.path();
    git(root_b, &["init", "-q"]);
    git(root_b, &["config", "user.email", "dev@example.com"]);
    git(root_b, &["config", "user.name", "dev"]);
    fs::write(
        root_b.join("lib.rs"),
        "fn other() {}\n#[test]\nfn test_other() { other(); }\n",
    )?;
    git(root_b, &["add", "."]);
    git(root_b, &["commit", "-q", "-m", "base"]);
    let root_b = root_b.canonicalize()?;
    let index_b = CodeIndex::new(&db, root_b.to_str().unwrap());
    index_b.refresh()?;
    index_a.refresh()?;
    let kept: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file WHERE r.kind='TESTS' AND r.receiver='call' AND f.project=?",
        [root_b.to_str().unwrap()],
        |r| r.get(0),
    )?;
    assert!(kept >= 1, "refreshing project A deleted project B TESTS");
    Ok(())
}

#[test]
fn go_implicit_interfaces_stay_in_go_and_span_package_files() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "pkg/speak.go",
            "package pkg\n\ntype Speaker interface {\n\tSpeak()\n}\n",
        ),
        (
            "pkg/dog.go",
            "package pkg\n\ntype Dog struct{}\n\nfunc (d Dog) Speak() {}\n",
        ),
        (
            "Other.java",
            "interface Speaker { void Speak(); }\nclass Dog { void Speak() {} }\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let go_impl: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r
         JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file
         JOIN code_symbol t ON t.id=r.target
         WHERE r.kind='IMPLEMENTS' AND r.receiver='implicit'
           AND f.path='pkg/dog.go' AND s.name='Dog' AND t.name='Speaker'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(go_impl, 1, "Go Dog should implement Speaker across files");
    let java_impl: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r
         JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file
         WHERE r.kind='IMPLEMENTS' AND r.receiver='implicit' AND f.path='Other.java'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        java_impl, 0,
        "Java types must not get Go implicit IMPLEMENTS"
    );

    fs::write(
        root.join("pkg/dog.go"),
        "package pkg\n\ntype Dog struct{}\n\nfunc (d Dog) Sit() {}\n",
    )?;
    index.refresh()?;
    let stale: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r
         JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file
         WHERE r.kind='IMPLEMENTS' AND r.receiver='implicit' AND f.path='pkg/dog.go'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(stale, 0, "stale implicit IMPLEMENTS remained after reindex");
    Ok(())
}

#[test]
fn same_line_semantic_edges_keep_distinct_targets() -> Result<()> {
    let graph = memora_code::RevisionGraph::from_sources(
        "t",
        &[(
            "lib.rs",
            "struct FileChange;\nstruct RiskScore;\nfn work(a: FileChange, b: RiskScore) {}\n",
        )],
    )?;
    let targets: Vec<_> = graph
        .relations
        .iter()
        .filter(|r| r.kind == "USES_TYPE" && r.from_id.contains("work"))
        .map(|r| r.to_id.clone())
        .collect();
    assert!(
        targets.iter().any(|id| id.contains("FileChange")),
        "{targets:?}"
    );
    assert!(
        targets.iter().any(|id| id.contains("RiskScore")),
        "{targets:?}"
    );
    Ok(())
}

#[test]
fn generic_arguments_and_field_writes_and_test_names() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        r#"
pub struct FileChange { pub path: String }
pub fn hold(items: Vec<FileChange>) { let _ = items; }
pub fn write(change: &mut FileChange) { change.path = "x".into(); }
pub fn read(change: &FileChange) { let _ = change.path.len(); }
pub fn Latest() {}
pub fn Tester() {}
#[test]
fn test_hold() { hold(Vec::new()); }
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let hold = index.graph_neighbors("hold", None, "USES_TYPE", "out", 1)?;
    assert!(
        hold.neighbors.iter().any(|n| n.symbol.name == "FileChange"),
        "{hold:?}"
    );
    let reads_from_write: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         WHERE r.kind='READS_FIELD' AND s.name='write' AND r.name='path'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        reads_from_write, 0,
        "assignment LHS should not count as READS_FIELD"
    );
    let writes: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         WHERE r.kind='WRITES_FIELD' AND s.name='write' AND r.name='path'",
        [],
        |r| r.get(0),
    )?;
    assert!(writes >= 1, "field write missing");
    let reads: i64 = db.query_row(
        "SELECT count(*) FROM code_rel r JOIN code_symbol s ON s.id=r.src
         WHERE r.kind='READS_FIELD' AND s.name='read' AND r.name='path'",
        [],
        |r| r.get(0),
    )?;
    assert!(reads >= 1, "field read missing");
    for name in ["Latest", "Tester"] {
        let is_test: i64 = db.query_row(
            "SELECT is_test FROM code_symbol WHERE name=?",
            [name],
            |r| r.get(0),
        )?;
        assert_eq!(is_test, 0, "{name} misclassified as a test");
    }
    Ok(())
}

#[test]
fn emits_construct_async_type_inheritance_access_and_override_edges() -> Result<()> {
    let (tmp, db) = project(&[(
        "service.ts",
        r#"
interface Input { value: string }
class Output { value = "" }
class Base {
    run(value: Input): Output { return new Output(); }
}
class Child extends Base {
    async run(value: Input): Promise<Output> {
        const result = new Output();
        await load(result);
        result.value = value.value;
        return result;
    }
}
function caller(value: Input): Output {
    const child = new Child();
    return child.run(value);
}
async function load(value: Output): Promise<Output> { return value; }
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for kind in [
        "CONSTRUCTS",
        "ASYNC_CALLS",
        "PARAM_TYPE",
        "RETURNS_TYPE",
        "EXTENDS",
        "OVERRIDES",
        "ACCESSES",
        "DATA_FLOWS",
    ] {
        assert!(count_kind(&db, kind) >= 1, "{kind} edge missing");
    }
    let snapshot = index.snapshot_ndjson()?;
    for kind in [
        "CONSTRUCTS",
        "ASYNC_CALLS",
        "PARAM_TYPE",
        "RETURNS_TYPE",
        "EXTENDS",
        "OVERRIDES",
        "ACCESSES",
        "DATA_FLOWS",
    ] {
        assert!(snapshot.contains(kind), "{kind} absent from snapshot");
    }
    let revision = memora_code::RevisionGraph::from_sources(
        "test-revision",
        &[(
            "service.ts",
            r#"
interface Input { value: string }
class Output {}
class Base {
    run(value: Input): Output { return new Output(); }
}
class Child extends Base {
    run(value: Input): Output { return new Output(); }
}
"#,
        )],
    )?;
    assert!(
        revision
            .relations
            .iter()
            .any(|relation| relation.kind == "OVERRIDES"),
        "committed revision graph omitted OVERRIDES: {:?}",
        revision.relations
    );
    Ok(())
}

#[test]
fn emits_http_call_edges_with_external_targets() -> Result<()> {
    let (tmp, db) = project(&[(
        "client.js",
        "// serde marker keeps the narrow request extractor active\nfunction send(value) { rpc(\"save\", value); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        count_kind(&db, "HTTP_CALLS") >= 1,
        "HTTP_CALLS edge missing"
    );
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("external:http:save"), "{snapshot}");
    Ok(())
}

#[test]
fn emits_service_boundary_and_event_edges_with_external_targets() -> Result<()> {
    let (tmp, db) = project(&[(
        "boundaries.ts",
        r#"
@tool("search")
function searchTool() { return "ok"; }

@GrpcMethod("Greeter", "SayHello")
function sayHello() { return "ok"; }

function publish(bus: any) {
    bus.emit("order.created", {});
    bus.on("order.created", handle);
    configure("DATABASE_URL");
    dependsOn("redis");
}

const router = {
    list: publicProcedure.query(() => "ok"),
};

const viewer = gql`query Viewer { viewer { id } }`;
function handle() {}
"#,
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    for kind in [
        "EMITS",
        "LISTENS_ON",
        "HANDLES_TOOL",
        "HANDLES_GRPC",
        "HANDLES_GRAPHQL",
        "HANDLES_TRPC",
        "CONFIGURES",
        "RESOURCE_DEPENDS_ON",
    ] {
        assert!(count_kind(&db, kind) >= 1, "{kind} edge missing");
    }
    let snapshot = index.snapshot_ndjson()?;
    for external in [
        "external:channel:order.created",
        "external:tool:search",
        "external:grpc:Greeter",
        "external:graphql:query Viewer",
        "external:trpc:query list",
        "external:config:DATABASE_URL",
        "external:resource:redis",
    ] {
        assert!(
            snapshot.contains(external),
            "{external} absent from snapshot\n{snapshot}"
        );
    }
    for snapshot in [
        index.snapshot_ndjson_profile(memora_code::IndexProfile::Fast)?,
        index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Fast)?,
    ] {
        for kind in ["HANDLES_TOOL", "CONFIGURES", "RESOURCE_DEPENDS_ON"] {
            assert!(
                snapshot.contains(&format!("\"type\":\"{kind}\"")),
                "{snapshot}"
            );
        }
        for kind in [
            "EMITS",
            "LISTENS_ON",
            "HANDLES_GRPC",
            "HANDLES_GRAPHQL",
            "HANDLES_TRPC",
        ] {
            assert!(
                !snapshot.contains(&format!("\"type\":\"{kind}\"")),
                "{snapshot}"
            );
        }
    }
    let revision = memora_code::RevisionGraph::from_sources(
        "boundary-revision",
        &[(
            "boundaries.ts",
            r#"
@tool("search")
function searchTool() { return "ok"; }
function publish(bus: any) {
    bus.emit("order.created", {});
    bus.on("order.created", handle);
}
const router = { list: publicProcedure.query(() => "ok") };
const viewer = gql`query Viewer { viewer { id } }`;
function handle() {}
"#,
        )],
    )?;
    for kind in [
        "EMITS",
        "LISTENS_ON",
        "HANDLES_TOOL",
        "HANDLES_GRAPHQL",
        "HANDLES_TRPC",
    ] {
        assert!(
            revision
                .relations
                .iter()
                .any(|relation| relation.kind == kind),
            "revision graph omitted {kind}: {:?}",
            revision.relations
        );
    }
    assert!(
        revision
            .relations
            .iter()
            .any(|relation| relation.to_id == "external:channel:order.created"),
        "revision graph omitted channel external"
    );
    Ok(())
}

#[test]
fn hcl_and_yaml_semantics_are_consistent_across_graph_profiles() -> Result<()> {
    use memora_code::IndexProfile::{Fast, Full, SyntaxOnly};
    use serde_json::Value;

    let (tmp, db) = project(&[
        (
            "infra/variables.tf",
            "variable \"region\" { default = \"us-east-1\" }\n",
        ),
        (
            "infra/main.tf",
            r#"resource "aws_s3_bucket" "ledger" {
  bucket = "ledger-${var.region}"
  literal = "data.aws_ami.decoy.id"
  # var.comment
  tags = [for var in [] : var.shadow]
  missing = var.remote
  choice = var.ambiguous
}

output "ledger_bucket" { value = aws_s3_bucket.ledger[0].bucket }
data "aws_ami" "decoy" {}
variable "comment" {}
variable "shadow" {}
variable "ambiguous" {}
"#,
        ),
        ("infra/duplicate.tf", "variable \"ambiguous\" {}\n"),
        (
            "other/variables.tf",
            "variable \"region\" {}\nvariable \"remote\" {}\n",
        ),
        (
            "infra/prod.tfvars",
            r#"region = "us-west-2"
tags = {
  env = "prod"
}
"#,
        ),
        (
            "infra/service.hcl",
            "datacenter = \"dc1\"\nvariable \"region\" {}\njob \"ledger\" { ref = var.region }\n",
        ),
        (
            "ledger.yaml",
            "service:\n  name: ledger\n  limits:\n    memory: 512Mi\nroutes:\n  - path: /add\n---\n{\"display name\": ledger, 'extra:key': enabled}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let bucket = "compound-v1:infra/main.tf:resource:terraform.resource.aws_s3_bucket.ledger";
    let output = "compound-v1:infra/main.tf:config:terraform.output.ledger_bucket";
    let region = "compound-v1:infra/variables.tf:config:terraform.variable.region";
    let yaml = |key| format!("compound-v1:ledger.yaml:section:yaml.section.{key}");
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
                    .find(|row| row["type"] == kind && row["from_id"] == from && row["to_id"] == to)
            };
            for id in [
                bucket.to_owned(),
                output.to_owned(),
                region.to_owned(),
                "compound-v1:infra/prod.tfvars:setting:terraform.setting.region".to_owned(),
                "compound-v1:infra/prod.tfvars:setting:terraform.setting.tags".to_owned(),
                "compound-v1:infra/service.hcl:setting:terraform.setting.datacenter".to_owned(),
                "compound-v1:infra/service.hcl:config:terraform.job.ledger".to_owned(),
                yaml("service"),
                yaml("routes"),
                yaml("display name"),
                yaml("extra:key"),
            ] {
                assert!(
                    rows.iter().any(|row| row["id"] == id),
                    "{profile:?} missing {id}"
                );
            }
            assert!(edge("DEFINES", "file:ledger.yaml", &yaml("service")).is_some());
            assert!(rows.iter().all(|row| row["id"] != yaml("limits")));
            let semantic = profile != SyntaxOnly;
            for (kind, from, to) in [
                ("RESOURCE_DEPENDS_ON", bucket, region),
                ("RESOURCE_DEPENDS_ON", output, bucket),
                (
                    "RESOURCE_DEPENDS_ON",
                    "compound-v1:infra/service.hcl:config:terraform.job.ledger",
                    "compound-v1:infra/service.hcl:config:terraform.variable.region",
                ),
                ("CONFIGURES", bucket, "external:config:aws_s3_bucket.ledger"),
            ] {
                assert_eq!(
                    edge(kind, from, to).is_some(),
                    semantic,
                    "{profile:?} missing {kind} {from} -> {to}: {snapshot}"
                );
            }
            if semantic {
                assert_eq!(
                    edge("RESOURCE_DEPENDS_ON", bucket, region).unwrap()["line"],
                    2
                );
            }
            for address in ["data.aws_ami.decoy", "var.comment", "var.shadow"] {
                assert!(
                    !rows.iter().any(|row| {
                        row["type"] == "RESOURCE_DEPENDS_ON"
                            && row["from_id"] == bucket
                            && row["to_id"]
                                .as_str()
                                .is_some_and(|id| id.ends_with(address))
                    }),
                    "false {address} dependency in {profile:?}"
                );
            }
            for target in [
                "compound-v1:other/variables.tf:config:terraform.variable.remote",
                "compound-v1:infra/duplicate.tf:config:terraform.variable.ambiguous",
                "compound-v1:infra/main.tf:config:terraform.variable.ambiguous",
            ] {
                assert!(edge("RESOURCE_DEPENDS_ON", bucket, target).is_none());
            }
        }
    }
    Ok(())
}
