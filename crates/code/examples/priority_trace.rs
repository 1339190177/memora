//! Measure real tail batches against a private, in-memory projection of the
//! frozen index. No benchmark questions or answers enter the ordering process.
use anyhow::{Result, ensure};
use memora_code::CodeIndex;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::{collections::HashSet, io, time::Instant};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let source = args.next().expect("index.sqlite");
    let cap: usize = args.next().unwrap_or_default().parse()?;
    let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project: String = db.query_row("SELECT project FROM code_scope", [], |r| r.get(0))?;
    let index = CodeIndex::new(&db, &project);
    let history: Vec<String> = serde_json::from_reader(io::stdin())?;
    let mut hints = Vec::new();
    for query in history {
        for hit in index.search(&query, 12, false, &[])?.hits {
            if !hints.contains(&hit.location.path) {
                if hints.len() == 32 {
                    hints.remove(0);
                }
                hints.push(hit.location.path);
            }
        }
    }
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
         CREATE TEMP TABLE code_vector(id INTEGER PRIMARY KEY, key BLOB, vector BLOB);
         INSERT INTO temp.code_vector
         SELECT v.id, v.key, CASE WHEN d.seq <= (
              SELECT max(seq) FROM code_filled JOIN code_ref USING(input) WHERE module IS NOT NULL
         ) THEN v.vector END FROM main.code_vector v JOIN code_filled d ON d.input=v.id;",
    )?;
    let mut queue = index.automatic_queue(&[], &[])?;
    let total = queue.backlog();
    ensure!(
        total > 0 && queue.queued().brief == total,
        "unexpected tail {:?}",
        queue.queued()
    );
    let client = memora_model::client(15);
    let infer = |texts: &[&str]| memora_model::encode_measured(&client, 18885, texts);
    if cap > 0 {
        infer(&["warm up"])?;
    }
    let start = Instant::now();
    queue.order_background_tail(&hints)?;
    let sort_ms = start.elapsed().as_secs_f64() * 1000.;
    eprintln!(
        "{} hints, {total} inputs, sort {sort_ms:.2} ms",
        hints.len()
    );
    let mut seen = HashSet::new();
    let mut tokens = 0;
    while let Some(batch) = queue.take(false, 32, 8192)? {
        ensure!(batch.kind() == "brief");
        let ids = batch.input_ids();
        ensure!(ids.iter().all(|id| seen.insert(*id)));
        if tokens < cap {
            let (vectors, usage) = infer(&batch.texts())?;
            tokens += usage.expect("llama-server prompt_tokens required");
            queue.commit(batch, vectors)?;
            let ms = start.elapsed().as_secs_f64() * 1000.;
            println!("{}", json!({"inputs":ids,"ms":ms,"tokens":tokens}));
        } else {
            println!("{}", json!({"inputs":ids}));
        }
    }
    ensure!(seen.len() == total);
    if tokens < cap {
        ensure!(queue.depths().summary_open() == 0);
    }
    eprintln!("{} inputs, {} prompt tokens", seen.len(), tokens);
    Ok(())
}
