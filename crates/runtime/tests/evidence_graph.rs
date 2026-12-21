#![cfg(feature = "code")]

use memora_runtime::{MemoraService, evidence::*};
use serde_json::{Value, json};
use std::{collections::HashSet, fs, path::Path, process::Command};
use tempfile::TempDir;

struct Repo {
    dir: TempDir,
    service: MemoraService,
}
impl Repo {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        for (name, text) in files {
            write(root, name, text);
        }
        git(root, &["add", "."]);
        let service = MemoraService::open(":memory:", root).unwrap();
        Self { dir, service }
    }
    fn path(&self) -> &Path {
        self.dir.path()
    }
    fn graph(&self) -> Graph {
        self.service.evidence_graph(false, 1).unwrap()
    }
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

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

fn export(graph: &Graph) -> Value {
    let mut bytes = vec![];
    graph.export(&mut bytes).unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    let nodes = json["nodes"].as_array().unwrap();
    let ids: HashSet<_> = nodes.iter().map(|n| n["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), nodes.len());
    assert_eq!(json["directed"], true);
    assert_eq!(json["multigraph"], true);
    for link in json["links"].as_array().unwrap() {
        for field in ["source", "target"] {
            assert!(ids.contains(link[field].as_str().unwrap()), "{link}");
        }
    }
    for group in json["hyperedges"].as_array().unwrap() {
        for id in group["members"].as_array().unwrap() {
            assert!(ids.contains(id.as_str().unwrap()));
        }
    }
    json
}

fn route(a: &str, b: &str) -> PathRequest {
    PathRequest {
        source: a.into(),
        target: b.into(),
        weighted: false,
        filters: Filters {
            direction: Direction::Out,
            depth: 8,
            min_confidence: 0.,
            relations: vec![],
        },
    }
}

fn context(seed: &str) -> QueryRequest {
    QueryRequest {
        expand_hubs: false,
        seeds: vec![seed.into()],
        query: String::new(),
        strategy: Strategy::Bfs,
        limit: 40,
        budget: 32_768,
        filters: route("", "").filters,
    }
}

const GUIDE: &str = "# Refund Policy\n\nSee [rules](rules.md#refund-eligibility).\n\n## Workflow\n\n1. Check `RefundService.validate`.\n2. Store `storeRefund()`.\n";
const RULES: &str = "# Refund Eligibility\n\nEligibility requires `src/refund.py::validateRefund` and `src/ledger.rs::Ledger::charge`.\n";
const PYTHON: &str = "from .store import storeRefund\nclass RefundService:\n    def validate(self, value):\n        return validateRefund(value)\ndef validateRefund(value):\n    return storeRefund(value)\n";
const RUST: &str = "pub struct Ledger;\nimpl Ledger {\n    fn charge(&self) { save() }\n}\npub fn save() {\n    db.execute(\"INSERT INTO refund_log (id) VALUES (?1)\", [id])?;\n}\n";
fn refund() -> Repo {
    Repo::new(&[
        ("docs/guide.md", GUIDE),
        ("docs/rules.md", RULES),
        ("src/refund.py", PYTHON),
        (
            "src/store.py",
            "def storeRefund(value):\n    return value\n",
        ),
        ("src/ledger.rs", RUST),
    ])
}

#[test]
fn document_to_code_to_sql_with_auditable_paths_and_call_chains() {
    let repo = refund();
    let graph = repo.graph();
    assert_eq!(graph.report().coverage.markdown_parsed, 2);
    let mut req = route("Refund Policy", "table:refund_log");
    let path = graph.path(&req).unwrap();
    assert_eq!(path.hops, 4);
    assert_eq!(
        path.edges
            .iter()
            .map(|s| (
                s.edge.evidence.relation.as_str(),
                s.edge.evidence.source_file.as_str(),
                s.edge.evidence.line
            ))
            .collect::<Vec<_>>(),
        [
            ("REFERENCES", "docs/guide.md", 3),
            ("REFERENCES", "docs/rules.md", 3),
            ("CALLS", "src/ledger.rs", 3),
            ("WRITES", "src/ledger.rs", 6)
        ]
    );
    assert!(path.nodes[2].id.starts_with("compound-v1:"));
    assert_eq!(
        path.confidence,
        Some(
            path.edges
                .iter()
                .map(|e| e.edge.evidence.confidence)
                .fold(1., f64::min)
        )
    );
    assert!(path.edges.iter().all(|e| !e.reversed));
    req.filters.relations = vec!["calls".into()];
    assert!(!graph.path(&req).unwrap().found);
    req.filters.relations.clear();
    req.filters.depth = 3;
    assert_eq!(graph.path(&req).unwrap().status, "depth_limit");
    req.filters.depth = 8;
    std::mem::swap(&mut req.source, &mut req.target);
    assert!(!graph.path(&req).unwrap().found);
    for d in [Direction::In, Direction::Both] {
        req.filters.direction = d;
        let reverse = graph.path(&req).unwrap();
        assert_eq!(reverse.hops, 4);
        assert!(reverse.edges.iter().all(|e| e.reversed));
        assert_eq!(reverse.edges[0].edge.target, "table:refund_log");
    }
    let chain = graph
        .chain("RefundService.validate", "src/store.py::storeRefund", 4, 0.)
        .unwrap();
    assert_eq!(chain.hops, 2);
    assert!(
        chain
            .edges
            .iter()
            .all(|e| e.edge.evidence.relation == "CALLS")
    );
    assert!(
        !graph
            .chain("storeRefund", "RefundService::validate", 4, 0.)
            .unwrap()
            .found
    );
    assert!(
        graph
            .chain("Refund Policy", "validateRefund", 4, 0.)
            .is_err()
    );
    let snap = export(&graph);
    assert_eq!(snap["hyperedges"].as_array().unwrap().len(), 1);
    assert_eq!(
        snap["hyperedges"][0]["members"].as_array().unwrap().len(),
        5
    );
    assert!(
        snap["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["relation"] == "IMPORTS" && e["target"] == "file:src/store.py")
    );
    let warm = repo.graph();
    assert_eq!(warm.report().coverage.markdown_reused, 2);
    assert_eq!(snap, export(&warm));
}

#[test]
fn bounded_multi_seed_queries_and_community_members_are_grounded() {
    let repo = refund();
    let graph = repo.graph();
    let mut q = context("Refund Policy");
    q.seeds.push("Ledger::charge".into());
    for strategy in [Strategy::Bfs, Strategy::Dfs] {
        q.strategy = strategy;
        let result = graph.query(&q).unwrap();
        assert_eq!(result.seeds.len(), 2);
        assert_eq!(
            result
                .nodes
                .iter()
                .find(|n| n.node.id == "table:refund_log")
                .unwrap()
                .depth,
            2
        );
        assert_eq!(result.hyperedges.len(), 1);
        assert!(result.nodes.iter().any(|n| n.node.label == "storeRefund"));
        assert!(!result.truncated);
    }
    q.seeds.clear();
    q.query = "refund eligibility".into();
    assert_eq!(
        graph.query(&q).unwrap().seeds,
        ["section:docs/rules.md#refund-eligibility"]
    );
    q.query = "不存在该实体xyzfoobar".into();
    assert!(graph.query(&q).unwrap().nodes.is_empty());
    q = context("Refund Policy");
    q.budget = 1024;
    let small = graph.query(&q).unwrap();
    assert!(small.truncated);
    assert!(serde_json::to_vec(&small).unwrap().len() <= 1024);
    assert!(small.nodes.len() <= small.edges.len() + 1);
    for algorithm in [Algorithm::Leiden, Algorithm::Louvain] {
        let a = graph.communities(algorithm, 1., 0., 100, true).unwrap();
        assert!(a.modularity.is_finite());
        assert_eq!(a.total, a.communities.len());
        assert_eq!(
            a.communities
                .iter()
                .flat_map(|c| &c.members)
                .collect::<HashSet<_>>()
                .len(),
            graph.report().nodes
        );
        assert!(a.bridges.iter().all(|b| b.from_community != b.to_community));
    }
}

#[test]
fn citations_use_locations_and_section_scoped_evidence_without_guessing() {
    let repo = Repo::new(&[
        (
            "docs/a.md",
            r#"---
title: `hiddenFunction()`
---
# Guide
[policy](refund%20guide.md#refund-eligibility-1)
[use][ledger]
[range](../src/ledger.rs#L3-L3)
`src/ledger.rs:5-6`
`src/ledger.rs::Ledger::charge`
`Ledger.charge`
`other()`
`hiddenFunction() missing`
`print()`
`Wrong.charge`
`npx @x/y run`
[no](https://example.com/outside)
[pdf](policy.PDF)
![image](../src/ledger.rs)
`billing/run.pdf`

```rs
`hiddenFunction()`
# False heading
```

[ledger]: ../src/ledger.rs
## Nested
`save`
# New section
`save`
## Owner
`Ledger` accepts `charge`.
# Unrelated
`charge`
"#,
        ),
        (
            "docs/refund guide.md",
            "# Refund Eligibility\n\n## Refund Eligibility\n\nA\n",
        ),
        ("src/ledger.rs", RUST),
        (
            "src/extra.rs",
            "pub fn other() {}\nfn hiddenFunction() {}\npub fn print() {}\n",
        ),
        ("src/b.rs", "pub fn other() {}\n"),
    ]);
    let graph = repo.graph();
    let data = export(&graph);
    let coverage = graph.report().coverage;
    let refs: Vec<_> = data["links"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["relation"] == "REFERENCES")
        .collect();
    let lines: HashSet<_> = refs.iter().map(|e| e["line"].as_u64().unwrap()).collect();
    assert_eq!(
        lines,
        HashSet::from([5, 6, 7, 8, 9, 10, 28, 32]),
        "{refs:#?}"
    );
    assert_eq!(refs.len(), 9);
    assert!(
        refs.iter()
            .any(|e| e["target"] == "section:docs/refund guide.md#refund-eligibility-1")
    );
    assert!(refs.iter().any(|e| e["resolution"] == "contextual_mention"
        && e["target"].as_str().unwrap().ends_with(":save")));
    assert!(
        !data["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["label"] == "False heading")
    );
    assert_eq!(coverage.ambiguous_mentions, 1);
    assert_eq!(
        coverage.unresolved_mentions, 1,
        "{:?}",
        coverage.diagnostics
    );
    assert!(
        coverage
            .diagnostics
            .iter()
            .any(|d| d.mention == "other()" && d.candidates.len() == 2)
    );
    assert!(
        graph
            .path(&route("Guide", "other"))
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    assert!(
        !graph
            .path(&route("Guide", "src/b.rs::other"))
            .unwrap()
            .found
    );
    let mut sibling = route("New section", "save");
    sibling.filters.relations = vec!["REFERENCES".into()];
    assert!(!graph.path(&sibling).unwrap().found);
    // Its "Owner" subsection legitimately describes a method that calls save.
    assert!(graph.path(&route("New section", "save")).unwrap().found);
    let mut req = route("Nested", "save");
    assert_eq!(graph.path(&req).unwrap().confidence, Some(0.95));
    req.filters.min_confidence = 0.96;
    assert!(!graph.path(&req).unwrap().found);
}

#[test]
fn rewiring_cached_documents_tracks_additions_renames_ignores_and_deletions() {
    let repo = Repo::new(&[
        ("a.md", "# Entry\n\n`performWork()`\n"),
        ("src/a.rs", "fn performWork() {}\n"),
    ]);
    let root = repo.path();
    let req = route("Entry", "performWork");
    let graph = repo.graph();
    let first = graph.path(&req).unwrap().nodes[1].id.clone();
    write(root, "src/b.rs", "fn performWork() {}\n");
    // An untracked file cannot disambiguate or invalidate an indexed definition.
    assert!(repo.graph().path(&req).unwrap().found);
    git(root, &["add", "src/b.rs"]);
    let duplicate = repo.graph();
    assert_eq!(duplicate.report().coverage.markdown_reused, 1);
    assert_eq!(duplicate.report().coverage.ambiguous_mentions, 1);
    assert!(!duplicate.path(&route("Entry", &first)).unwrap().found);
    write(root, ".gitignore", "src/a.rs\n");
    git(root, &["add", ".gitignore"]);
    let ignored = repo.graph();
    let second = ignored.path(&req).unwrap().nodes[1].id.clone();
    assert_ne!(first, second);
    assert!(ignored.path(&route("Entry", &first)).is_err());
    fs::remove_file(root.join("src/b.rs")).unwrap();
    let removed = repo.graph();
    assert_eq!(removed.report().coverage.unresolved_mentions, 1);
    assert!(removed.path(&req).is_err());
    write(root, "src/b.rs", "\nfn performWork() { different(); }\n");
    let moved = repo.graph();
    assert_eq!(moved.path(&req).unwrap().nodes[1].id, second);
    assert_eq!(moved.path(&req).unwrap().nodes[1].line, 2);
    write(root, "a.md", "# Entry\n\nNo code citation.\n");
    let edited = repo.graph();
    assert_eq!(edited.report().coverage.markdown_parsed, 1);
    assert!(!edited.path(&req).unwrap().found);
    write(root, "a.md", "# Entry\n\napi_key=token\n");
    let hidden = repo.graph();
    assert!(hidden.path(&req).is_err());
    assert!(hidden.report().coverage.skipped_sensitive > 0);
    fs::remove_file(root.join("a.md")).unwrap();
    assert!(repo.graph().path(&req).is_err());
}

#[test]
fn concept_merging_preserves_sites_and_keeps_workflow_groups_non_traversable() {
    let repo = Repo::new(&[
        (
            "domain.md",
            r#"# 退款流程

1. Validate [[Refund authorization policy]].
2. Store [[Refund authoriztaion policy]].
3. Publish [[Refund-authorization_policy]].

## 规则

- 必须执行 `validateRefund()`

**Refund authorization policy**: reviewed.

# 概念：退款资格
[[退款资格]] 由经办人复核。
"#,
        ),
        ("src/r.py", "def validateRefund():\n    return True\n"),
    ]);
    let graph = repo.graph();
    let data = export(&graph);
    let terms: Vec<_> = data["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "concept")
        .collect();
    assert_eq!(terms.len(), 2, "{terms:?}");
    assert_eq!(graph.report().coverage.merged_entities, 2);
    let mut req = route("step:domain.md:3", "step:domain.md:4");
    assert!(!graph.path(&req).unwrap().found);
    req.filters.direction = Direction::Both;
    req.filters.relations = vec!["MENTIONS".into()];
    let via = graph.path(&req).unwrap();
    assert_eq!(via.hops, 2);
    assert_eq!(via.confidence, Some(0.8));
    assert_eq!(
        graph.path(&route("规则", "validateRefund")).unwrap().hops,
        2
    );
    assert_eq!(
        graph
            .path(&route("概念：退款资格", "term:退款资格"))
            .unwrap()
            .hops,
        1
    );
    let mut q = context("规则");
    q.seeds.clear();
    q.query = "经办人复核".into();
    assert_eq!(
        graph.query(&q).unwrap().seeds,
        ["section:domain.md#概念退款资格"]
    );
}

#[test]
fn full_symbol_and_document_coverage_project_isolation_and_no_pdf() {
    let repo = Repo::new(&[("skip.pdf", "%PDF-1.7\n# Not a markdown document")]);
    let root = repo.path();
    let code = (0..450)
        .map(|i| format!("fn work_{i}() {{}}\n"))
        .collect::<String>();
    write(root, "lib.rs", &code);
    for i in 0..211 {
        write(
            root,
            &format!("docs/r{i:03}.md"),
            &format!("# Policy {i}\n\n`work_{}()`\n", i + 239),
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("docs/r000.md"), root.join("alias.md")).unwrap();
    git(root, &["add", "."]);
    let graph = repo.graph();
    let report = graph.report();
    assert_eq!(report.entity_counts["code_symbol"], 450);
    assert_eq!(report.entity_counts["document"], 211);
    assert_eq!(report.relation_counts["REFERENCES"], 211);
    assert_eq!(
        graph.path(&route("Policy 210", "work_449")).unwrap().hops,
        1
    );
    assert!(!export(&graph).to_string().contains("skip.pdf"));
    let other = Repo::new(&[("x.md", "# Other\n\n`work_449()`\n")]);
    let db = tempfile::NamedTempFile::new().unwrap();
    MemoraService::open(db.path(), root)
        .unwrap()
        .evidence_graph(false, 1)
        .unwrap();
    let isolated = MemoraService::open(db.path(), other.path())
        .unwrap()
        .evidence_graph(false, 1)
        .unwrap();
    assert_eq!(isolated.report().coverage.unresolved_mentions, 1);
    assert!(!isolated.report().entity_counts.contains_key("code_symbol"));
}

#[test]
fn approved_domain_edges_join_stable_symbols_and_expire_with_their_sources() {
    use memora_knowledge::{NodeKind, ReviewAction};
    let source = "# Refund rule\n\n- Refunds must use validateRefund before publishing.\n";
    let repo = Repo::new(&[
        ("docs/rules.md", source),
        ("src/refund.py", PYTHON),
        (
            "src/store.py",
            "def storeRefund(value):\n    return value\n",
        ),
    ]);
    repo.service.knowledge_build(1).unwrap();
    let store = repo.service.knowledge().unwrap();
    let nodes = store.nodes(false, 1).unwrap();
    let rule = nodes
        .iter()
        .find(|n| n.kind == NodeKind::Rule && n.name == "Refund rule")
        .unwrap();
    let code = nodes
        .iter()
        .find(|n| n.name == "validateRefund" && n.kind == NodeKind::CodeSymbol)
        .unwrap();
    let mut req = route(&rule.id, "storeRefund");
    req.filters.relations = vec!["ENFORCED_BY".into(), "CALLS".into()];
    let candidate = store
        .relations(true, 1)
        .unwrap()
        .into_iter()
        .find(|r| r.from_id == rule.id && r.to_id == code.id)
        .unwrap();
    assert!(!repo.graph().path(&req).unwrap().found);
    assert!(
        !repo
            .service
            .evidence_graph(true, 1)
            .unwrap()
            .path(&req)
            .unwrap()
            .found
    );
    repo.service
        .knowledge_review(&candidate.id, ReviewAction::Approve, "owner", 1)
        .unwrap();
    let graph = repo.graph();
    let path = graph.path(&req).unwrap();
    assert_eq!(path.hops, 2, "{path:?}");
    assert_eq!(&path.nodes[1].id, code.symbol_id.as_ref().unwrap());
    assert_eq!(graph.path(&route(&code.id, "storeRefund")).unwrap().hops, 1);
    let id = path.edges[0].edge.evidence.review_id.as_ref().unwrap();
    repo.service
        .knowledge_review(id, ReviewAction::Revoke, "owner", 2)
        .unwrap();
    assert!(!repo.graph().path(&req).unwrap().found);
    let pending = repo.service.evidence_graph(true, 2).unwrap();
    assert!(!pending.path(&req).unwrap().found);
    write(
        repo.path(),
        "docs/rules.md",
        "# Changed title\n\nNo current claim\n",
    );
    let stale = repo.graph();
    assert!(stale.path(&req).is_err());
    write(
        repo.path(),
        "src/refund.py",
        &format!("# Different digest\n{PYTHON}"),
    );
    let changed = repo.graph();
    assert!(changed.path(&route(&code.id, "storeRefund")).is_err());
    assert_eq!(
        changed
            .chain("validateRefund", "storeRefund", 2, 0.)
            .unwrap()
            .hops,
        1
    );
}

// A local HTTP stub deliberately violates the advertised schema and source
// contract. Validation must be enforced independently of the provider.
fn infer(repo: &Repo, response: Option<Value>, refresh: bool) -> ModelReport {
    infer_model(repo, response, refresh, "mock-model")
}

fn infer_model(
    repo: &Repo,
    response: Option<Value>,
    refresh: bool,
    model: &'static str,
) -> ModelReport {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut replies = vec![json!({"data":[{"id":model}]})];
        if let Some(value) = response {
            replies.push(json!({"choices":[{"message":{"content":value.to_string()},"finish_reason":"stop"}]}));
        }
        for (i, reply) in replies.into_iter().enumerate() {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(
                line.contains(if i == 0 {
                    "GET /v1/models "
                } else {
                    "POST /v1/chat/completions "
                }),
                "{line}"
            );
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            if i > 0 {
                let mut data = vec![0; length];
                reader.read_exact(&mut data).unwrap();
                let payload: Value = serde_json::from_slice(&data).unwrap();
                assert_eq!(payload["response_format"]["type"], "json_schema");
                let user = payload["messages"][1]["content"].as_str().unwrap();
                assert!(user.contains("RefundService"));
                assert!(!user.contains("Invisible") && !user.contains("OffScope"));
            }
            let body = reply.to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    let report = repo
        .service
        .graph_infer(
            &ModelOptions {
                port,
                model: model.into(),
                scope: "docs/claim.md".into(),
                limit: 1,
                refresh,
            },
            2,
        )
        .unwrap();
    server.join().unwrap();
    report
}

#[test]
fn grounded_claims_require_review_and_a_live_unambiguous_version() {
    use memora_knowledge::ReviewAction::*;
    let claim = "# Authorization\n\nRefundService implements Refund Policy for compliance.\n\n```\nInvisible example\n```\n";
    let repo = Repo::new(&[
        ("docs/claim.md", claim),
        ("docs/policy.md", "# Refund Policy\n\nOffScope\n"),
        ("src/refund.py", PYTHON),
    ]);
    let response = json!({"relations":[
        {"line":3,"subject":"RefundService","relation":"IMPLEMENTS","object":"Refund Policy","rationale":"for compliance"},
        {"line":3,"subject":"RefundService","relation":"CALLS","object":"Refund Policy"},
        {"line":3,"subject":"RefundService","relation":"IMPLEMENTS","object":"InventedSymbol"},
        {"line":3,"subject":"RefundService","relation":"IMPLEMENTS","object":"Refund Policy","rationale":"invented reason"},
        {"line":6,"subject":"Invisible","relation":"IMPLEMENTS","object":"example"},
        {"line":777,"subject":"RefundService","relation":"IMPLEMENTS","object":"Refund Policy"}
    ]});
    let report = infer(&repo, Some(response), false);
    assert_eq!(report.staged, 1, "{:?}", report.errors);
    assert_eq!(report.rejected, 5);
    let cached = infer(&repo, None, false);
    assert_eq!((cached.reused, cached.calls, cached.staged), (1, 0, 0));
    let graph = repo.graph();
    assert_eq!(graph.report().coverage.model_pending, 1);
    let p = &graph.proposals()[0];
    assert_eq!(p.target, "section:docs/policy.md#refund-policy");
    assert!(p.source.starts_with("compound-v1:"));
    let mut req = route("RefundService", "Refund Policy");
    req.filters.relations = vec!["IMPLEMENTS".into()];
    assert!(!graph.path(&req).unwrap().found);
    let inspect = || {
        repo.service
            .evidence_graph(true, 3)
            .unwrap()
            .path(&req)
            .unwrap()
            .found
    };
    assert!(inspect());
    let review = |action| repo.service.graph_review(&p.id, action, "owner", 3);
    review(Reject).unwrap();
    assert!(!inspect());
    review(Reopen).unwrap();
    review(Approve).unwrap();
    assert!(review(Approve).is_err());
    let approved = repo.graph();
    let path = approved.path(&req).unwrap();
    assert_eq!(path.confidence, Some(0.75));
    assert_eq!(
        path.edges[0].edge.evidence.rationale.as_deref(),
        Some("for compliance")
    );
    let mut json = vec![];
    approved.export_graphify(&mut json).unwrap();
    let graphify = serde_json::from_slice::<Value>(&json).unwrap();
    let implemented = graphify["links"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["relation"] == "implements" && e["review_id"] == p.id)
        .unwrap();
    assert_eq!(implemented["rationale"], "for compliance");
    assert_eq!(implemented["confidence"], "INFERRED");
    review(Revoke).unwrap();
    assert!(!inspect());
    review(Reopen).unwrap();
    review(Approve).unwrap();
    write(
        repo.path(),
        "src/refund.py",
        &format!("{PYTHON}\n# body changed\n"),
    );
    assert!(!inspect());
    assert!(review(Revoke).is_err());
    let rebound = infer(&repo, None, false);
    assert_eq!((rebound.calls, rebound.reused, rebound.staged), (0, 1, 1));
    assert!(!repo.graph().path(&req).unwrap().found);
    assert!(inspect());
    let second = repo.graph().proposals()[0].id.clone();
    assert_ne!(p.id, second);
    write(
        repo.path(),
        "src/other.py",
        "class RefundService:\n    pass\n",
    );
    git(repo.path(), &["add", "src/other.py"]);
    assert!(
        repo.service
            .evidence_graph(true, 3)
            .unwrap()
            .proposals()
            .is_empty()
    );
    fs::remove_file(repo.path().join("src/other.py")).unwrap();
    write(
        repo.path(),
        "docs/policy.md",
        "# Refund Policy\n\nDifferent scope.\n",
    );
    assert!(!inspect());
    write(
        repo.path(),
        "docs/claim.md",
        "# Authorization\n\nClaim removed.\n",
    );
    assert!(repo.graph().proposals().is_empty());
    assert!(
        repo.service
            .graph_review(&second, Approve, "owner", 4)
            .is_err()
    );
}

#[test]
fn literal_statements_link_entities_after_normalization_without_implying_calls() {
    let repo = Repo::new(&[
        (
            "design.md",
            r#"# 退款设计

[[退款政策]] 依赖 [[身份核验]]。
- [[身份核验]] requires `src/auth.py::verify`.
`RefundService` implements [[退款政策]].
`RefundService` does not implement [[排除规则]].
If enabled, [[退款政策]] requires [[可选能力]].
[[退款政策]] 依赖 [[风险检查]]？
[[退款政策]] requires `missing()`.
[[退款政策]] requires `ambiguous()`.
[[退款政策]] calls `src/auth.py::verify`.
[[退款政策]] requires [[退款政策]].
[[退款政策]] requires [[Refund authoriztaion policy]].
[[Refund authorization policy]] is part of [[Refund module]].
"#,
        ),
        (
            "src/auth.py",
            "def verify():\n    pass\ndef ambiguous():\n    pass\n",
        ),
        (
            "src/refund.py",
            "class RefundService:\n    pass\ndef ambiguous():\n    pass\n",
        ),
        ("concepts.md", "[[Refund authorization policy]]\n"),
    ]);
    let graph = repo.graph();
    let path = graph.path(&route("RefundService", "verify")).unwrap();
    assert_eq!(
        path.edges
            .iter()
            .map(|s| (s.edge.evidence.relation.as_str(), s.edge.evidence.line))
            .collect::<Vec<_>>(),
        [("IMPLEMENTS", 5), ("DEPENDS_ON", 3), ("REQUIRES", 4)]
    );
    assert_eq!(path.confidence, Some(0.95));
    for forbidden in ["排除规则", "可选能力", "风险检查", "src/auth.py::ambiguous"] {
        // Identical function bodies may be linked by SIMILAR_TO. Only test
        // the explicitly declared relations, independent of code similarity.
        let mut req = route("RefundService", forbidden);
        req.filters.relations = vec!["IMPLEMENTS".into(), "DEPENDS_ON".into(), "REQUIRES".into()];
        let path = graph.path(&req).unwrap();
        assert!(!path.found, "{forbidden}: {:?}", path.edges);
    }
    assert!(!graph.chain("RefundService", "verify", 8, 0.).unwrap().found);
    let merged = graph.path(&route("退款政策", "Refund module")).unwrap();
    assert_eq!((merged.hops, merged.confidence), (2, Some(0.8)));
    assert_eq!(graph.report().relation_counts["REQUIRES"], 2);
    assert_eq!(graph.report().coverage.ambiguous_mentions, 1);
}

#[test]
fn a_unique_sql_table_shares_its_symbol_across_declarations_reads_and_writes() {
    let repo = Repo::new(&[
        ("a.rs", RUST),
        (
            "schema.sql",
            "CREATE TABLE IF NOT EXISTS refund_log(id INTEGER PRIMARY KEY);\n",
        ),
        (
            "guide.md",
            "# Ledger reference\n\n`schema.sql::refund_log`\n",
        ),
        (
            "reader.rs",
            "fn list_all() {\n    db.query_row(\"SELECT id FROM refund_log\", [], |row| row.get(0))?;\n}\nfn prepare_only() { db.prepare(\"SELECT id FROM refund_log\")?; }\n",
        ),
    ]);
    let graph = repo.graph();
    let write_path = graph.path(&route("save", "table:refund_log")).unwrap();
    assert_eq!(write_path.hops, 1);
    assert_eq!(write_path.nodes[1].source_file, "schema.sql");
    assert_eq!(
        write_path.edges[0].edge.evidence.resolution,
        "static_sql_schema"
    );
    let schema = graph
        .path(&route("Ledger reference", "refund_log"))
        .unwrap();
    assert_eq!(schema.nodes[1].id, write_path.nodes[1].id);
    let mut unexecuted = route("prepare_only", "refund_log");
    unexecuted.filters.relations = vec!["READS".into()];
    assert!(!graph.path(&unexecuted).unwrap().found);
    assert_eq!(
        graph.path(&route("list_all", "refund_log")).unwrap().edges[0]
            .edge
            .evidence
            .relation,
        "READS"
    );
    write(
        repo.path(),
        "additional.sql",
        "CREATE TABLE refund_log(id INTEGER);\n",
    );
    git(repo.path(), &["add", "additional.sql"]);
    let ambiguous = repo.graph();
    let writes = ambiguous.path(&route("save", "table:refund_log")).unwrap();
    assert_eq!(writes.nodes[1].kind, "table");
    for file in ["schema.sql", "additional.sql"] {
        let mut req = route("save", &format!("{file}::refund_log"));
        req.filters.relations = vec!["WRITES".into()];
        assert!(!ambiguous.path(&req).unwrap().found);
    }
}

#[test]
fn a_component_uses_only_a_matching_live_manifest_and_the_original_symbol_alias() {
    let repo = Repo::new(&[
        ("Cargo.toml", "[workspace]\nmembers=[\"billing\"]\n"),
        (
            "billing/Cargo.toml",
            "[package]\nname=\"billing-domain\"\nversion=\"0.1.0\"\n",
        ),
        ("billing/src/lib.rs", "pub fn charge() {}\n"),
    ]);
    repo.service.knowledge_build(1).unwrap();
    let graph = repo.graph();
    let req = route("billing-domain", "charge");
    let path = graph.path(&req).unwrap();
    assert_eq!(path.hops, 1);
    assert_eq!(path.edges[0].edge.evidence.relation, "REALIZED_BY");
    assert_eq!(
        path.edges[0].edge.evidence.source_file,
        "billing/src/lib.rs"
    );
    write(
        repo.path(),
        "billing/Cargo.toml",
        "[package]\nname=\"renamed\"\nversion=\"0.1.0\"\n",
    );
    assert!(repo.graph().path(&req).is_err());
}

#[test]
fn explicit_previews_require_the_original_visible_non_sensitive_bytes() {
    let source = "fn leaf() {}\nfn start() { leaf(); }\n// Not part of this path.\n";
    let repo = Repo::new(&[("lib.rs", source)]);
    let graph = repo.graph();
    let report = graph.chain("start", "leaf", 3, 0.).unwrap();
    let preview = || {
        graph
            .source_lines(report.edges.iter().map(|s| s.edge.evidence))
            .unwrap()
    };
    let first = preview();
    assert_eq!(first["lib.rs"].len(), 1);
    assert_eq!(first["lib.rs"][&2], "fn start() { leaf(); }");
    write(
        repo.path(),
        "lib.rs",
        "fn leaf() {}\nfn start() { leaf(); } // edited\n",
    );
    assert!(preview().is_empty());
    write(repo.path(), "lib.rs", source);
    write(repo.path(), ".gitignore", "lib.rs\n");
    git(repo.path(), &["add", ".gitignore"]);
    assert!(preview().is_empty());
    write(repo.path(), ".gitignore", "");
    for text in [
        format!("{source}// api_key=sample\n"),
        format!(
            "fn leaf() {{}}\nfn start() {{ leaf(); }} // {}\n",
            "x".repeat(1024)
        ),
    ] {
        write(repo.path(), "lib.rs", &text);
        let snapshot = repo.graph();
        let call = snapshot.chain("start", "leaf", 3, 0.).unwrap();
        assert_eq!(call.edges.len(), 1);
        let lines = snapshot
            .source_lines(call.edges.iter().map(|s| s.edge.evidence))
            .unwrap();
        assert!(lines.values().all(|m| m.is_empty()));
    }
}

#[test]
fn markdown_variants_share_the_tracked_text_index_and_wiki_resolution() {
    let repo = Repo::new(&[
        ("notes.qmd", "# Quarto\n\n`issueInvoice()`\n"),
        ("summary.skill", "# Skill\n\n[[notes#quarto]]\n"),
        ("docs/start.MD", "# Start\n\n[go](../summary.skill#skill)\n"),
        ("lib.py", "def issueInvoice(): pass\n"),
        ("ignored.pdf", "# Never read PDF\n"),
    ]);
    fs::write(repo.path().join("archive.skill"), b"\x00fake").unwrap();
    git(repo.path(), &["add", "archive.skill"]);
    let graph = repo.graph();
    assert_eq!(graph.report().coverage.markdown_parsed, 3);
    let path = graph.path(&route("Start", "issueInvoice")).unwrap();
    assert_eq!(path.hops, 3);
    assert!(
        path.edges
            .iter()
            .all(|s| s.edge.evidence.relation == "REFERENCES")
    );
}

fn claim_response() -> Value {
    json!({"relations":[
        {"line":3, "subject":"RefundService", "relation":"IMPLEMENTS",
         "object":"Refund Policy", "rationale":""}
    ]})
}

const CLAIM: &str = "# Authorization\n\nRefundService implements Refund Policy.\n";

#[test]
fn cached_grounded_claim_can_bind_after_a_collision_disappears() {
    let repo = Repo::new(&[
        ("docs/claim.md", CLAIM),
        ("docs/policy.md", "# Refund Policy\n"),
        ("a.py", PYTHON),
        ("b.py", PYTHON),
    ]);
    let first = infer(&repo, Some(claim_response()), false);
    assert_eq!((first.calls, first.staged), (1, 0));
    assert_eq!((first.unbound, first.rejected), (1, 0));
    assert!(repo.graph().proposals().is_empty());
    fs::remove_file(repo.path().join("b.py")).unwrap();
    let cached = infer(&repo, None, false);
    assert_eq!((cached.calls, cached.reused, cached.staged), (0, 1, 1));
    assert_eq!((cached.unbound, cached.rejected), (0, 0));
    let current = repo.graph();
    assert_eq!(current.report().coverage.model_pending, 1);
    let mut req = route("RefundService", "Refund Policy");
    req.filters.relations = vec!["IMPLEMENTS".into()];
    assert!(!current.path(&req).unwrap().found);
    assert!(
        repo.service
            .evidence_graph(true, 3)
            .unwrap()
            .path(&req)
            .unwrap()
            .found
    );
}

#[test]
fn successful_refresh_expires_only_pending_claims_from_the_refreshed_batch() {
    use memora_knowledge::ReviewAction::*;
    let repo = Repo::new(&[
        ("docs/claim.md", CLAIM),
        ("docs/policy.md", "# Refund Policy\n"),
        ("a.py", PYTHON),
    ]);
    let first = infer(&repo, Some(claim_response()), false);
    assert_eq!(first.staged, 1);
    let old = repo.graph().proposals()[0].id.clone();
    let mut req = route("RefundService", "Refund Policy");
    req.filters.relations = vec!["IMPLEMENTS".into()];
    let inspect = || {
        repo.service
            .evidence_graph(true, 3)
            .unwrap()
            .path(&req)
            .unwrap()
            .found
    };
    assert!(inspect());
    assert_eq!(
        infer(&repo, Some(json!({"unexpected": []})), true)
            .errors
            .len(),
        1
    );
    assert!(
        inspect(),
        "an unsuccessful request must not retire a candidate"
    );
    let empty = json!({"relations":[]});
    let refreshed = infer(&repo, Some(empty.clone()), true);
    assert!(refreshed.errors.is_empty());
    assert!(repo.graph().proposals().is_empty());
    assert!(!inspect());
    assert!(
        repo.service
            .graph_review(&old, Approve, "owner", 3)
            .is_err()
    );
    assert_eq!(infer(&repo, None, false).staged, 0);
    assert!(!inspect());

    infer(&repo, Some(claim_response()), true);
    assert!(inspect());
    repo.service
        .graph_review(&old, Approve, "owner", 4)
        .unwrap();
    infer_model(&repo, Some(claim_response()), false, "another-model");
    infer(&repo, Some(empty), true);
    let current = repo.graph();
    assert_eq!(current.proposals().len(), 2);
    assert_eq!(current.report().coverage.model_pending, 1);
    assert!(
        current.path(&req).unwrap().found,
        "the reviewed fact is retained"
    );
    repo.service.graph_review(&old, Revoke, "owner", 5).unwrap();
    assert!(!repo.graph().path(&req).unwrap().found);
    assert!(inspect(), "the other model's candidate is retained");
}

#[test]
fn refresh_preserves_pending_evidence_in_unprocessed_batches_of_the_same_file() {
    let text = format!(
        "{CLAIM}{}RefundService implements Refund Policy.\n",
        "Another line.\n".repeat(46)
    );
    let repo = Repo::new(&[
        ("docs/claim.md", &text),
        ("docs/policy.md", "# Refund Policy\n"),
        ("src/refund.py", PYTHON),
    ]);
    let first = infer(&repo, Some(claim_response()), false);
    assert!(first.truncated);
    let mut response = claim_response();
    response["relations"][0]["line"] = json!(50);
    let second = infer(&repo, Some(response), false);
    assert_eq!((second.calls, second.reused, second.staged), (1, 1, 1));
    assert_eq!(repo.graph().report().coverage.model_pending, 2);
    let refresh = infer(&repo, Some(json!({"relations":[]})), true);
    assert!(refresh.truncated);
    let data = serde_json::to_value(repo.graph().proposals()).unwrap();
    assert_eq!(data.as_array().unwrap().len(), 1);
    assert_eq!(data[0]["line"], 50);
}

#[test]
fn long_section_tail_remains_searchable_across_text_events_and_cache_hits() {
    let large = format!(
        "# Catalogue\n\n{} tailsignal\n\n{} endmarker\n",
        "filler ".repeat(1800),
        "注释".repeat(3500)
    );
    let repo = Repo::new(&[("guide.md", &large)]);
    for query in ["tailsignal", "endmarker"] {
        let mut req = context("");
        req.seeds.clear();
        req.query = query.into();
        assert_eq!(
            repo.graph().query(&req).unwrap().seeds,
            ["section:guide.md#catalogue"]
        );
    }
}

#[test]
fn model_can_see_end_of_long_markdown_line_but_cannot_fuse_physical_lines() {
    let text = format!(
        "# Authorization\n\n{} RefundService implements Refund Policy.\n\n`RefundService\nimplements Refund Policy`.\n",
        "evidence ".repeat(225)
    );
    let repo = Repo::new(&[
        ("docs/claim.md", &text),
        ("docs/policy.md", "# Refund Policy\n"),
        ("a.py", PYTHON),
    ]);
    let mut response = claim_response();
    let mut multiline = response["relations"][0].clone();
    multiline["line"] = json!(5);
    response["relations"]
        .as_array_mut()
        .unwrap()
        .push(multiline);
    let summary = infer(&repo, Some(response), false);
    assert_eq!((summary.staged, summary.rejected), (1, 1));
    let data = serde_json::to_value(repo.graph().proposals()).unwrap();
    assert_eq!(data[0]["line"], 3);
    assert!(
        data[0]["evidence"]
            .as_str()
            .unwrap()
            .ends_with("implements Refund Policy.")
    );
}

#[test]
fn inline_code_line_is_the_actual_symbol_site() {
    let repo = Repo::new(&[
        (
            "guide.md",
            "# Launcher\n\nCall `\nissueInvoice()\n` here.\n",
        ),
        ("invoice.py", "def issueInvoice(): pass\n"),
    ]);
    let g = repo.graph();
    let p = g.path(&route("Launcher", "issueInvoice")).unwrap();
    assert!(p.found);
    assert_eq!(p.edges[0].edge.evidence.line, 4);
}

#[test]
fn an_oversized_unicode_line_can_resume_without_losing_its_original_line_number() {
    let text = format!(
        "RefundService {} RefundService implements Refund Policy.\n",
        "文".repeat(2150)
    );
    let repo = Repo::new(&[
        ("docs/claim.md", &text),
        ("docs/policy.md", "# Refund Policy\n"),
        ("a.py", PYTHON),
    ]);
    let first = infer(&repo, Some(json!({"relations": []})), false);
    assert_eq!(
        (first.calls, first.split_lines, first.truncated),
        (1, 1, true)
    );
    let mut response = claim_response();
    response["relations"][0]["line"] = json!(1);
    let next = infer(&repo, Some(response), false);
    assert_eq!((next.reused, next.calls, next.staged), (1, 1, 1));
    assert!(!next.truncated);
    let evidence = serde_json::to_value(repo.graph().proposals()).unwrap();
    assert_eq!(evidence[0]["line"], 1);
    assert!(
        evidence[0]["evidence"]
            .as_str()
            .unwrap()
            .ends_with("implements Refund Policy.")
    );
}
