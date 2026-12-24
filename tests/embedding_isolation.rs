//! Backend identity isolates automatic code vectors and memory embeddings.
#![cfg(all(feature = "code", feature = "local-model"))]
use anyhow::Result;
use memora::{Center, code::TrackedTree, embedding, model};
use rusqlite::params;
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}

fn read_http(stream: &mut impl Read) -> (String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let n = stream.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buf[..header_end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.split_once(':').and_then(|(name, value)| {
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap_or(0))
                    })
                })
                .unwrap_or(0);
            if buf.len() >= header_end + 4 + length {
                break;
            }
        }
    }
    let request = String::from_utf8_lossy(&buf);
    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
    let body = request.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (path, body)
}

fn serve(handler: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (path, body) = read_http(&mut stream);
            let (status, payload) = handler(&path, &body);
            let reason = if status == 200 { "OK" } else { "ERR" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
}

fn llama_server() -> u16 {
    serve(|path, body| {
        match path {
        "/v1/models" => (
            200,
            r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#.into(),
        ),
        "/props" => (
            200,
            r#"{"model_path":"/missing.gguf","model_alias":"Qwen3-Embedding-0.6B-Q8_0","build_info":"b1","total_slots":1}"#
                .into(),
        ),
        "/v1/embeddings" => embedding_response(body, 1.0),
        _ => (404, "{}".into()),
    }
    })
}

fn onnx_server() -> u16 {
    serve(|path, body| match path {
        "/v1/models" => (
            200,
            r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"onnxruntime"}]}"#.into(),
        ),
        "/v1/embeddings" => embedding_response(body, -1.0),
        _ => (404, "{}".into()),
    })
}

fn embedding_response(body: &str, first: f32) -> (u16, String) {
    if !body.contains("Qwen3-Embedding-0.6B-Q8_0") {
        return (400, "{}".into());
    }
    let count = body.matches("Instruct:").count().max(1);
    let mut values = vec![0.0f32; embedding::DIM];
    values[0] = first;
    let row = serde_json::json!({"index": 0, "embedding": values});
    let data = (0..count)
        .map(|i| {
            let mut item = row.clone();
            item["index"] = i.into();
            item
        })
        .collect::<Vec<_>>();
    (
        200,
        serde_json::json!({"model":"Qwen3-Embedding-0.6B-Q8_0","data": data}).to_string(),
    )
}

fn fill(center: &Center, sign: f32) -> Result<()> {
    let engine = center.engine();
    let index = engine.code_index();
    let mut queue = index.automatic_queue(&[], &[])?;
    while let Some(batch) = queue.take(false, 32, 3000)? {
        let vectors = batch
            .texts()
            .iter()
            .map(|_| {
                let mut values = vec![0.; embedding::DIM];
                values[0] = sign;
                embedding::Unit::new(values)
            })
            .collect::<Result<Vec<_>>>()?;
        queue.commit(batch, vectors)?;
    }
    Ok(())
}

fn namespace(db: &rusqlite::Connection, project: &str) -> Result<Vec<u8>> {
    Ok(db.query_row(
        "SELECT namespace FROM code_scope WHERE project=?",
        [project],
        |r| r.get(0),
    )?)
}

fn space_key(port: u16) -> Result<String> {
    Ok(embedding::space_backend_key(
        &model::resolve_embedding_space(&model::client(2), port)?,
    ))
}

fn unit(first: f32) -> Result<embedding::Unit> {
    let mut values = vec![0.; embedding::DIM];
    values[0] = first;
    embedding::Unit::new(values)
}

#[test]
fn same_alias_different_backend_uses_a_different_namespace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    git(&root, &["add", "a.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    let weights = [7; 32];
    index.bind_worktree(&tree, &weights, || Ok(()))?;
    let llama = namespace(center.connection(), center.project())?;
    index.bind_worktree_backend(&tree, &weights, model::ONNX_BACKEND, false, || Ok(()))?;
    let onnx = namespace(center.connection(), center.project())?;
    assert_ne!(llama, onnx);
    index.bind_worktree(&tree, &weights, || Ok(()))?;
    assert_eq!(namespace(center.connection(), center.project())?, llama);
    Ok(())
}

#[test]
fn switching_back_reuses_the_previous_backend_vectors() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn first() {}\nfn second() {}\n")?;
    git(&root, &["add", "a.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    let weights = [5; 32];
    index.bind_worktree(&tree, &weights, || Ok(()))?;
    fill(&center, 1.)?;
    let llama_vectors: i64 = center.connection().query_row(
        "SELECT count(*) FROM code_vector WHERE vector IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    assert!(llama_vectors > 0);
    index.bind_worktree_backend(&tree, &weights, model::ONNX_BACKEND, false, || Ok(()))?;
    fill(&center, -1.)?;
    let hits = index.bind_worktree(&tree, &weights, || Ok(()))?;
    assert_eq!(hits as i64, llama_vectors);
    Ok(())
}

#[test]
fn existing_llama_namespace_stays_valid_after_backend_column() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    git(&root, &["add", "a.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    index.bind_worktree(&tree, &[1; 32], || Ok(()))?;
    fill(&center, 1.)?;
    let before = namespace(center.connection(), center.project())?;
    center.connection().execute(
        "UPDATE code_scope SET backend='llama.cpp' WHERE project=?",
        [center.project()],
    )?;
    index.bind_worktree(&tree, &[1; 32], || Ok(()))?;
    assert_eq!(namespace(center.connection(), center.project())?, before);
    let filled: i64 = center.connection().query_row(
        "SELECT count(*) FROM code_vector WHERE vector IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    assert!(filled > 0);
    Ok(())
}

#[test]
fn external_port_backend_change_rebinds_the_code_namespace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    git(&root, &["add", "a.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    let llama = llama_server();
    let onnx = onnx_server();
    let bind = |port: u16| -> Result<Vec<u8>> {
        let space = model::resolve_embedding_space(&model::client(2), port)?;
        index.bind_worktree_backend(
            &tree,
            &space.weights,
            space.namespace_backend(),
            space.legacy_llama,
            || Ok(()),
        )?;
        namespace(center.connection(), center.project())
    };
    let first = bind(llama)?;
    let second = bind(onnx)?;
    assert_ne!(first, second);
    assert_eq!(bind(llama)?, first);
    Ok(())
}

#[test]
fn memory_embeddings_do_not_cross_backends_and_switch_back_reuses_rows() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut store = memora::MemoryStore::open(":memory:", &root)?;
    let id = store.propose(
        "test",
        memora::Proposal {
            kind: memora::Kind::Episodic,
            content: "keep llama vectors when the backend changes".into(),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    store.review(id, memora::Review::Approve, "test", 2)?;
    let llama = llama_server();
    let onnx = onnx_server();
    let llama_key = space_key(llama)?;
    let onnx_key = space_key(onnx)?;
    assert_ne!(llama_key, onnx_key);
    store.connection().execute(
        "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
        params![id, embedding::MODEL, llama_key, "digest", unit(1.)?.bytes()],
    )?;
    let mut settings = model::Settings {
        embedding: onnx,
        ..model::Settings::default()
    };
    settings.save(store.connection())?;
    let onnx_matches =
        embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert!(onnx_matches.scores.is_empty());
    store.connection().execute(
        "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
        params![id, embedding::MODEL, onnx_key, "digest", unit(-1.)?.bytes()],
    )?;
    let onnx_matches =
        embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert_eq!(onnx_matches.scores[&id], 1.);
    settings.embedding = llama;
    settings.save(store.connection())?;
    let llama_matches =
        embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert_eq!(llama_matches.scores[&id], 1.);
    Ok(())
}

#[test]
fn legacy_family_key_rows_do_not_match_the_current_embedding_space() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut store = memora::MemoryStore::open(":memory:", &root)?;
    let id = store.propose(
        "test",
        memora::Proposal {
            kind: memora::Kind::Episodic,
            content: "legacy family keys stay unread until re-embed".into(),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    store.review(id, memora::Review::Approve, "test", 2)?;
    let llama = llama_server();
    store.connection().execute(
        "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
        params![
            id,
            embedding::MODEL,
            embedding::LEGACY_LLAMA_BACKEND,
            "digest",
            unit(1.)?.bytes()
        ],
    )?;
    let settings = model::Settings {
        embedding: llama,
        ..model::Settings::default()
    };
    settings.save(store.connection())?;
    let matches = embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert!(matches.scores.is_empty());
    Ok(())
}

#[test]
fn distinct_embedding_spaces_do_not_share_memory_rows() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut store = memora::MemoryStore::open(":memory:", &root)?;
    let id = store.propose(
        "test",
        memora::Proposal {
            kind: memora::Kind::Episodic,
            content: "space keys isolate unverified llama weights".into(),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    store.review(id, memora::Review::Approve, "test", 2)?;
    let llama = llama_server();
    let live = space_key(llama)?;
    let other = embedding::space_backend_key(&model::EmbeddingSpace {
        backend: model::BackendIdentity {
            token: model::UNVERIFIED_LLAMA_BACKEND.into(),
        },
        weights: [9; 32],
        legacy_llama: false,
    });
    assert_ne!(live, other);
    store.connection().execute(
        "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
        params![id, embedding::MODEL, other, "digest", unit(1.)?.bytes()],
    )?;
    let settings = model::Settings {
        embedding: llama,
        ..model::Settings::default()
    };
    settings.save(store.connection())?;
    let matches = embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert!(matches.scores.is_empty());
    store.connection().execute(
        "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
        params![id, embedding::MODEL, live, "digest", unit(1.)?.bytes()],
    )?;
    let matches = embedding::matches(store.connection(), store.project(), "backend", 3, false)?;
    assert_eq!(matches.scores[&id], 1.);
    Ok(())
}

#[test]
fn external_llama_weight_change_rebinds_before_dense_search() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    git(&root, &["add", "a.rs"]);
    let first = root.join("first.gguf");
    let second = root.join("second.gguf");
    fs::write(&first, b"weights-a")?;
    fs::write(&second, b"weights-b")?;
    let path = std::sync::Arc::new(std::sync::Mutex::new(first.clone()));
    let reported = path.clone();
    let port = serve(move |request, body| match request {
        "/v1/models" => (
            200,
            r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#.into(),
        ),
        "/props" => (
            200,
            serde_json::json!({
                "model_path": reported.lock().unwrap().to_string_lossy(),
                "model_alias": "Qwen3-Embedding-0.6B-Q8_0",
                "build_info": "b1",
                "total_slots": 1
            })
            .to_string(),
        ),
        "/v1/embeddings" => embedding_response(body, 1.0),
        _ => (404, "{}".into()),
    });
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    let space = model::resolve_embedding_space(&model::client(2), port)?;
    index.bind_worktree_backend(
        &tree,
        &space.weights,
        space.namespace_backend(),
        space.legacy_llama,
        || Ok(()),
    )?;
    let before = namespace(center.connection(), center.project())?;
    fill(&center, 1.)?;
    let settings = model::Settings {
        embedding: port,
        ..model::Settings::default()
    };
    settings.save(center.connection())?;
    assert!(index.search("first value", 1, true, &[])?.semantic);
    *path.lock().unwrap() = second;
    let skipped = index.search("first value", 1, true, &[])?;
    assert!(!skipped.semantic);
    let space = model::resolve_embedding_space(&model::client(2), port)?;
    index.bind_worktree_backend(
        &tree,
        &space.weights,
        space.namespace_backend(),
        space.legacy_llama,
        || Ok(()),
    )?;
    let after = namespace(center.connection(), center.project())?;
    assert_ne!(before, after);
    fill(&center, 1.)?;
    assert!(index.search("first value", 1, true, &[])?.semantic);
    Ok(())
}

#[test]
fn memory_schema_migration_keeps_legacy_llama_rows() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("legacy.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "CREATE TABLE memory(
            id INTEGER PRIMARY KEY, project TEXT NOT NULL, fingerprint TEXT NOT NULL,
            kind TEXT NOT NULL, content TEXT NOT NULL, topic TEXT, state TEXT NOT NULL DEFAULT 'pending',
            observed_at INTEGER NOT NULL, valid_from INTEGER, valid_until INTEGER, replaces INTEGER,
            UNIQUE(project,fingerprint));
         CREATE TABLE embedding(
            memory_id INTEGER PRIMARY KEY REFERENCES memory, model TEXT NOT NULL,
            digest TEXT NOT NULL, vector BLOB NOT NULL);
         INSERT INTO memory(id,project,fingerprint,kind,content,state,observed_at)
         VALUES(1,'/tmp','fp','episodic','legacy','active',1);
         INSERT INTO embedding VALUES(1,'Qwen3-Embedding-0.6B-Q8_0','digest',x'00');",
    )?;
    drop(db);
    let opened = memora::MemoryStore::database(&path)?;
    let backend: String =
        opened.query_row("SELECT backend FROM embedding WHERE memory_id=1", [], |r| {
            r.get(0)
        })?;
    assert_eq!(backend, embedding::LEGACY_LLAMA_BACKEND);
    Ok(())
}
