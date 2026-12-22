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
    // Optional sustained feedback every N batches. History is independent
    // of evaluation cases. No concurrent writer or second model is required.
    let stride = args
        .next()
        .map(|v| v.parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project: String = db.query_row("SELECT project FROM code_scope", [], |r| r.get(0))?;
    let index = CodeIndex::new(&db, &project);
    let history: Vec<String> = serde_json::from_reader(io::stdin())?;
    let mut hints = Vec::new();
    ensure!(stride == 0 || !history.is_empty());
    for query in &history {
        for hit in index.search(query, 12, false, &[])?.hits {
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
    let mut schedule = vec![(0, hints.clone())];
    let mut order = Vec::new();
    let mut queries = history.iter().cycle();
    let mut batches = 0usize;
    let start = Instant::now();
    queue.order_background_tail(&hints)?;
    let sort_ms = start.elapsed().as_secs_f64() * 1000.;
    eprintln!(
        "{} hints, {total} inputs, sort {sort_ms:.2} ms",
        hints.len()
    );
    let mut seen = HashSet::new();
    let mut tokens = 0;
    while queue.backlog() > 0 {
        let mut query_ms = None;
        if stride > 0 && batches.is_multiple_of(stride) {
            let t = Instant::now();
            let result = index.search(queries.next().unwrap(), 12, true, &[])?;
            ensure!(
                result.semantic
                    && !result.offline
                    && !result.literal_only
                    && result.stale.is_empty()
            );
            query_ms = Some(t.elapsed().as_secs_f64() * 1000.);
            for hit in result.hits {
                let path = hit.location.path;
                if !path.is_empty() && !hints.contains(&path) {
                    if hints.len() == 32 {
                        hints.remove(0);
                    }
                    hints.push(path);
                }
            }
            if hints != schedule.last().unwrap().1 {
                queue.order_background_tail(&hints)?;
                schedule.push((batches, hints.clone()));
            }
        }
        let batch = queue.take(false, 32, 8192)?.expect("pending batch");
        batches += 1;
        ensure!(batch.kind() == "brief");
        let ids = batch.input_ids();
        ensure!(ids.iter().all(|id| seen.insert(*id)));
        if stride > 0 {
            order.push(ids.clone());
        }
        if tokens < cap {
            let (vectors, usage) = infer(&batch.texts())?;
            tokens += usage.expect("llama-server prompt_tokens required");
            queue.commit(batch, vectors)?;
            let ms = start.elapsed().as_secs_f64() * 1000.;
            let mut row = json!({"inputs":ids,"ms":ms,"tokens":tokens});
            if let Some(ms) = query_ms {
                row["query_ms"] = json!(ms);
            }
            println!("{row}");
        } else {
            println!("{}", json!({"inputs":ids}));
        }
    }
    ensure!(seen.len() == total);
    if tokens < cap {
        ensure!(queue.depths().summary_open() == 0);
    }
    if stride > 0 {
        ensure!(tokens < cap && queue.depths().summary_open() == 0);
        // Replay the exact hint stream on the original mask, without inference.
        db.execute_batch(
            "UPDATE temp.code_vector SET vector=NULL WHERE id IN
            (SELECT input FROM code_filled WHERE seq > (SELECT max(seq) FROM code_filled
             JOIN code_ref USING(input) WHERE module IS NOT NULL))",
        )?;
        let mut replay = index.automatic_queue(&[], &[])?;
        let mut changes = schedule.iter().peekable();
        for (i, expected) in order.iter().enumerate() {
            while let Some((_, paths)) = changes.next_if(|(at, _)| *at == i) {
                replay.order_background_tail(paths)?;
            }
            ensure!(
                &replay.take(false, 32, 8192)?.unwrap().input_ids() == expected,
                "unstable batch {i}"
            );
        }
        ensure!(replay.backlog() == 0 && changes.next().is_none());
        eprintln!(
            "stable {batches} batches, {} hint updates",
            schedule.len() - 1
        );
    }
    eprintln!("{} inputs, {} prompt tokens", seen.len(), tokens);
    Ok(())
}
