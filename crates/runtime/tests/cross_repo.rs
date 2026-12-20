use anyhow::Result;
use memora_memory::{Kind, Proposal, Review};
use memora_runtime::{MemoraService, TraverseRequest};
use std::fs;
use std::path::Path;

fn write_repo(dir: &Path, name: &str, dep: Option<&str>) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let mut cargo =
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    if let Some(dep) = dep {
        cargo.push_str(&format!("\n[dependencies]\n{dep} = \"0.1.0\"\n"));
    }
    fs::write(dir.join("Cargo.toml"), cargo).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn ledger_retry() {}\n").unwrap();
    fs::write(
        dir.join("openapi.json"),
        "{\"openapi\":\"3.0.0\",\"info\":{\"title\":\"ledger payments\"},\"paths\":{\"/pay\":{}}}",
    )
    .unwrap();
}

fn seed_code(service: &MemoraService, path: &str, qualified: &str, stable_id: &str) -> Result<()> {
    service.connection().execute_batch(
        "CREATE TABLE IF NOT EXISTS code_file(
           id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
           UNIQUE(project,path));
         CREATE TABLE IF NOT EXISTS code_symbol(
           id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
           kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
           snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
    )?;
    service.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,?2,'d')",
        rusqlite::params![service.project(), path],
    )?;
    let file_id: i64 = service.connection().query_row(
        "SELECT id FROM code_file WHERE project=? AND path=?",
        rusqlite::params![service.project(), path],
        |row| row.get(0),
    )?;
    service.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
         VALUES(?1,'ledger_retry',?2,'function',1,1,'fn ledger_retry(){}','[]',?3)",
        rusqlite::params![file_id, qualified, stable_id],
    )?;
    Ok(())
}

fn approve_topic(service: &mut MemoraService, topic: &str, content: &str, now: i64) -> Result<i64> {
    let id = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: content.into(),
            topic: Some(topic.into()),
            valid_until: None,
            replaces: None,
        },
        now,
    )?;
    service.review(id, Review::Approve, "local", now + 1)?;
    Ok(id)
}

#[test]
fn cross_repo_links_are_opt_in_and_hide_ineligible_memories() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = tmp.path().join("shared.sqlite3");
    let alpha = tmp.path().join("alpha");
    let beta = tmp.path().join("beta");
    write_repo(&alpha, "alpha", Some("beta"));
    write_repo(&beta, "beta", None);

    let mut alpha_svc = MemoraService::open(&db, &alpha)?;
    let mut beta_svc = MemoraService::open(&db, &beta)?;
    seed_code(
        &alpha_svc,
        "src/lib.rs",
        "ledger::ledger_retry",
        "compound-v1:alpha-retry",
    )?;
    seed_code(
        &beta_svc,
        "src/lib.rs",
        "ledger::ledger_retry",
        "compound-v1:beta-retry",
    )?;
    let alpha_memory = approve_topic(
        &mut alpha_svc,
        "retry-policy",
        "Retries reuse the original payment identity",
        1,
    )?;
    let beta_memory = approve_topic(
        &mut beta_svc,
        "retry-policy",
        "Retries reuse the original payment identity",
        3,
    )?;
    let pending = beta_svc.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Pending beta policy must stay hidden".into(),
            topic: Some("retry-policy".into()),
            valid_until: None,
            replaces: None,
        },
        5,
    )?;
    let rejected = beta_svc.propose(
        "local",
        Proposal {
            kind: Kind::Constraint,
            content: "Rejected beta policy must stay hidden".into(),
            topic: Some("other-policy".into()),
            valid_until: None,
            replaces: None,
        },
        6,
    )?;
    beta_svc.review(rejected, Review::Reject, "local", 7)?;

    alpha_svc.graph_sync(10)?;
    beta_svc.graph_sync(11)?;

    let isolated = alpha_svc.graph_traverse(
        &TraverseRequest {
            kind: Some("file".into()),
            key: Some("Cargo.toml".into()),
            depth: Some(2),
            ..Default::default()
        },
        12,
    )?;
    assert!(!isolated.cross_repo);
    assert!(
        isolated
            .nodes
            .iter()
            .all(|node| node.project == alpha_svc.project())
    );
    assert!(
        isolated
            .nodes
            .iter()
            .all(|node| node.key != beta_memory.to_string() && node.key != pending.to_string())
    );

    let crossed = alpha_svc.graph_traverse(
        &TraverseRequest {
            kind: Some("file".into()),
            key: Some("Cargo.toml".into()),
            depth: Some(3),
            cross_repo: true,
            ..Default::default()
        },
        13,
    )?;
    assert!(crossed.cross_repo);
    assert!(
        crossed
            .nodes
            .iter()
            .any(|node| node.project == beta_svc.project()),
        "{crossed:?}"
    );
    assert!(
        crossed.edges.iter().any(|edge| {
            edge.kind == "DEPENDS_ON"
                && edge.src_project == alpha_svc.project()
                && edge.dst_project == beta_svc.project()
        }),
        "{:?}",
        crossed.edges
    );
    let shared = alpha_svc.graph_traverse(
        &TraverseRequest {
            kind: Some("memory".into()),
            key: Some(alpha_memory.to_string()),
            depth: Some(2),
            cross_repo: true,
            ..Default::default()
        },
        14,
    )?;
    assert!(
        shared.edges.iter().any(|edge| {
            matches!(edge.kind.as_str(), "SHARES_TOPIC" | "SHARES_MEMORY")
                && (edge.dst_project == beta_svc.project()
                    || edge.src_project == beta_svc.project())
        }),
        "{shared:?}"
    );
    assert!(
        shared
            .nodes
            .iter()
            .any(|node| node.project == beta_svc.project() && node.key == beta_memory.to_string()),
        "{shared:?}"
    );
    let symbols = alpha_svc.graph_traverse(
        &TraverseRequest {
            kind: Some("code_symbol".into()),
            key: Some("compound-v1:alpha-retry".into()),
            depth: Some(2),
            cross_repo: true,
            ..Default::default()
        },
        15,
    )?;
    assert!(
        symbols
            .edges
            .iter()
            .any(|edge| edge.kind == "SHARES_SYMBOL"),
        "{symbols:?}"
    );
    for hidden in [pending, rejected] {
        assert!(
            crossed
                .nodes
                .iter()
                .all(|node| node.key != hidden.to_string()),
            "leaked {hidden} in {crossed:?}"
        );
    }
    let _ = alpha_memory;
    Ok(())
}

#[test]
fn generic_openapi_and_graphql_filenames_do_not_create_api_links() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = tmp.path().join("shared.sqlite3");
    let left = tmp.path().join("left-api");
    let right = tmp.path().join("right-api");
    fs::create_dir_all(&left)?;
    fs::create_dir_all(&right)?;
    fs::write(
        left.join("Cargo.toml"),
        "[package]\nname = \"leftapi\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(
        right.join("Cargo.toml"),
        "[package]\nname = \"rightapi\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(
        left.join("openapi.yaml"),
        "openapi: 3.0.0\ninfo:\n  title: Left billing API\npaths:\n  /bill:\n    get:\n      summary: Bill\n",
    )?;
    fs::write(
        right.join("openapi.yaml"),
        "openapi: 3.0.0\ninfo:\n  title: Right shipping API\npaths:\n  /ship:\n    get:\n      summary: Ship\n",
    )?;
    fs::write(left.join("schema.graphql"), "type LeftBill { id: ID }\n")?;
    fs::write(right.join("schema.graphql"), "type RightShip { id: ID }\n")?;

    let left_svc = MemoraService::open(&db, &left)?;
    let right_svc = MemoraService::open(&db, &right)?;
    left_svc.graph_sync(1)?;
    right_svc.graph_sync(2)?;
    let edges: i64 = left_svc.connection().query_row(
        "SELECT count(*) FROM graph_cross_edge WHERE kind='REFERENCES_API'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(edges, 0);
    Ok(())
}

#[test]
fn path_dependency_requires_canonical_match_not_basename() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = tmp.path().join("shared.sqlite3");
    let left = tmp.path().join("one").join("app");
    let right = tmp.path().join("two").join("app");
    fs::create_dir_all(&left)?;
    fs::create_dir_all(&right)?;
    fs::write(
        left.join("Cargo.toml"),
        "[package]\nname = \"leftapp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmissing = { path = \"../missing-app\" }\n",
    )?;
    fs::write(
        right.join("Cargo.toml"),
        "[package]\nname = \"rightapp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;

    let left_svc = MemoraService::open(&db, &left)?;
    let right_svc = MemoraService::open(&db, &right)?;
    left_svc.graph_sync(1)?;
    right_svc.graph_sync(2)?;
    let edges: i64 = left_svc.connection().query_row(
        "SELECT count(*) FROM graph_cross_edge WHERE kind='DEPENDS_ON'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(edges, 0);
    let _ = right_svc;
    Ok(())
}

#[test]
fn generic_names_and_schema_hosts_do_not_create_api_links() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = tmp.path().join("shared.sqlite3");
    let core = tmp.path().join("core");
    let docs = tmp.path().join("docs-api");
    fs::create_dir_all(&core)?;
    fs::create_dir_all(&docs)?;
    fs::write(
        core.join("Cargo.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(
        docs.join("Cargo.toml"),
        "[package]\nname = \"docsapi\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(
        docs.join("openapi.yaml"),
        "openapi: 3.0.0\ninfo:\n  title: Docs portal\npaths:\n  /schema:\n    get:\n      summary: See https://json-schema.org/draft/2020-12/schema and https://example.com/core\n",
    )?;

    let core_svc = MemoraService::open(&db, &core)?;
    let docs_svc = MemoraService::open(&db, &docs)?;
    core_svc.graph_sync(1)?;
    docs_svc.graph_sync(2)?;
    let edges: i64 = core_svc.connection().query_row(
        "SELECT count(*) FROM graph_cross_edge WHERE kind='REFERENCES_API'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(edges, 0);
    Ok(())
}
