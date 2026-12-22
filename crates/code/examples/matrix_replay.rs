//! Persistent-reader regression probe. Run on a private copy of the frozen
//! Pero database. Only the copy receives a single on-demand body vector.
use anyhow::{Result, ensure};
use memora_code::{CodeIndex, VectorCache};
use memora_model::{client, encode};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::time::Instant;

fn peak_kib() -> u64 {
    #[cfg(unix)]
    {
        // SAFETY: getrusage writes to an initialized, correctly sized struct.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            return usage.ru_maxrss as u64 / if cfg!(target_os = "macos") { 1024 } else { 1 };
        }
    }
    0
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let source = args.next().expect("index.sqlite from partial.py build");
    let port = args.next().unwrap_or("18885".into()).parse::<u16>()?;
    let dir = tempfile::tempdir()?;
    let copy = dir.path().join("matrix.sqlite");
    ensure!(
        !std::path::Path::new(&format!("{source}-wal")).exists()
            || std::fs::metadata(format!("{source}-wal"))?.len() == 0,
        "checkpoint the snapshot first"
    );
    std::fs::copy(&source, &copy)?;
    let db = Connection::open(&copy)?;
    let project: String = db.query_row("SELECT project FROM code_scope", [], |r| r.get(0))?;
    let http = client(15);
    {
        let index = CodeIndex::new(&db, &project);
        let mut queue = index.automatic_queue(&[], &[])?;
        ensure!(
            queue.backlog() == 0
                && queue.progress().chunk_vectors == 0
                && queue.progress().symbol_vectors == 84326
        );
        db.execute(
            "UPDATE code_ref SET wanted=1 WHERE id=(SELECT min(id) FROM code_ref
              WHERE chunk IS NOT NULL AND input IS NOT NULL)",
            [],
        )?;
        queue.poll_requests()?;
        let batch = queue.take(false, 1, 3000)?.expect("body request");
        ensure!(batch.kind() == "body");
        let v = encode(&http, port, &batch.texts())?;
        queue.commit(batch, v)?;
    }
    drop(db);
    let db = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
        CREATE TEMP TABLE code_revision AS SELECT * FROM main.code_revision;
        CREATE TEMP TABLE code_ref AS SELECT * FROM main.code_ref WHERE module IS NOT NULL;
        CREATE UNIQUE INDEX temp.by_id ON code_ref(id);
        CREATE UNIQUE INDEX temp.by_symbol ON code_ref(symbol);
        CREATE UNIQUE INDEX temp.by_module ON code_ref(module);
        CREATE UNIQUE INDEX temp.by_chunk ON code_ref(chunk);
        CREATE INDEX temp.by_scope ON code_ref(scope,input,symbol,chunk);
        CREATE TEMP TABLE ordered AS SELECT r.* FROM main.code_ref r JOIN code_filled d USING(input)
            WHERE r.symbol IS NOT NULL ORDER BY d.seq,r.id;",
    )?;
    // Use the stored worktree path. Verification, Git visibility and graph
    // expansion are all part of the timed path. Label lookup is not.
    let cache = VectorCache::default();
    let query = |_, text: &str| Ok(encode(&http, port, &[text])?.remove(0));
    let index = CodeIndex::new(&db, &project)
        .with_cache(&cache)
        .with_query_encoder(&query);
    let cases = include_str!("../../../eval/indexing/pero.tsv")
        .lines()
        .skip(1)
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .collect::<Vec<_>>();
    ensure!(cases.len() == 40);
    for (stage, limit) in [
        ("below", 65535),
        ("at", 65536),
        ("body", 65536),
        ("above", 65537),
        ("full", 84326),
    ] {
        db.execute("DELETE FROM temp.code_ref WHERE chunk IS NOT NULL", [])?;
        db.execute(
            "INSERT OR IGNORE INTO temp.code_ref SELECT * FROM temp.ordered WHERE rowid<=?",
            [limit],
        )?;
        if stage == "body" {
            db.execute("INSERT INTO temp.code_ref SELECT r.* FROM main.code_ref r JOIN code_filled USING(input)
                WHERE chunk IS NOT NULL ORDER BY r.id LIMIT 1",[])?;
        }
        // Invalidate the temporary projection exactly as a binding change
        // does. Keep one reader and cache alive through all five stages.
        db.execute("UPDATE temp.code_revision SET token=randomblob(16)", [])?;
        let n = db.query_row(
            "SELECT count(symbol)+count(chunk) FROM temp.code_ref",
            [],
            |r| r.get::<_, i32>(0),
        )?;
        ensure!(n == limit + i32::from(stage == "body"));
        let start = Instant::now();
        let warm = cache.warm(&index)?;
        let warm_ms = start.elapsed().as_secs_f64() * 1000.;
        for (id, c) in cases.iter().enumerate() {
            let start = Instant::now();
            let r = index.search(c[2], 12, true, &[])?;
            let ms = start.elapsed().as_secs_f64() * 1000.;
            ensure!(r.semantic && !r.offline && r.stale.is_empty() && !r.literal_only);
            let mut files = Vec::new();
            let mut symbol = 0;
            let line = c[3].parse::<usize>()?;
            for (j, h) in r.hits.iter().enumerate() {
                let l = &h.location;
                if !files.contains(&l.path) {
                    files.push(l.path.clone());
                }
                if symbol == 0
                    && l.path == c[0]
                    && l.name.rsplit("::").next() == Some(c[1])
                    && l.start == line
                {
                    symbol = j + 1;
                }
            }
            let file = files.iter().position(|p| p == c[0]).map_or(0, |p| p + 1);
            let digest = blake3::hash(&serde_json::to_vec(&r)?).to_hex().to_string();
            println!(
                "{}",
                json!({"stage":stage,"rows":n,"resident":warm.is_some(),"warm_ms":warm_ms,"id":id+1,
                "peak_kib":peak_kib(),"ms":ms,"file":file,"symbol":symbol,"digest":digest})
            );
        }
    }
    Ok(())
}
