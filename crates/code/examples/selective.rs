//! Replay summary indexing against a private SQLite vector table. Only query
//! text reaches retrieval. See eval/indexing/selective for the frozen labels.
use anyhow::{Context, Result, ensure};
use memora_code::{AutoQueue, CodeIndex, Results};
use memora_model::{Client, encode_measured};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::json;
use std::{collections::HashSet, io, sync::Mutex, time::Instant};

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

#[derive(Default, Serialize)]
struct Cost {
    inputs: usize,
    tokens: usize,
    infer_ms: f64,
}

fn fill(queue: &mut AutoQueue<'_>, client: &Client, ids: &[i64]) -> Result<Cost> {
    let mut cost = Cost::default();
    while cost.inputs < ids.len() {
        let b = queue
            .take(false, (ids.len() - cost.inputs).min(32), 8192)?
            .context("short queue")?;
        let next = cost.inputs + b.texts().len();
        ensure!(b.input_ids() == ids[cost.inputs..next], "unexpected batch");
        let start = Instant::now();
        let (vectors, tokens) = encode_measured(client, 18885, &b.texts())?;
        cost.infer_ms += ms(start);
        cost.tokens += tokens.context("missing usage")?;
        queue.commit(b, vectors)?;
        cost.inputs = next;
    }
    Ok(cost)
}

// Freeze the candidate list per file before checking which earlier queries
// already paid for the input. Aliases may link the same input to several files.
fn candidates<'a>(
    db: &Connection,
    project: &str,
    hits: impl Iterator<Item = &'a str>,
) -> Result<Vec<i64>> {
    let mut paths = Vec::new();
    let mut inputs = Vec::new();
    let mut stmt = db.prepare_cached(
        "SELECT r.input FROM code_file f JOIN code_symbol s ON s.file=f.id
        JOIN code_ref r ON r.symbol=s.id JOIN deferred d ON d.input=r.input
        WHERE f.project=? AND f.path=? GROUP BY r.input ORDER BY min(s.id) LIMIT 32",
    )?;
    for path in hits {
        if paths.contains(&path) {
            continue;
        }
        paths.push(path);
        for row in stmt.query_map([project, path], |r| r.get(0))? {
            let id = row?;
            if !inputs.contains(&id) {
                inputs.push(id);
            }
        }
        if paths.len() == 8 {
            break;
        }
    }
    Ok(inputs)
}

fn main() -> Result<()> {
    let path = std::env::args().nth(1).context("index.sqlite")?;
    let queries: Vec<String> = serde_json::from_reader(io::stdin())?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project: String = db.query_row("SELECT project FROM code_scope", [], |r| r.get(0))?;
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
        CREATE TEMP TABLE code_vector(id INTEGER PRIMARY KEY,key BLOB,vector BLOB);
        INSERT INTO temp.code_vector(id,key) SELECT id,key FROM main.code_vector;
        CREATE TEMP TABLE deferred(input INTEGER PRIMARY KEY);",
    )?;
    let client = memora_model::client(30);
    encode_measured(&client, 18885, &["warm up"])?;
    let index = CodeIndex::new(&db, &project);
    let start = Instant::now();
    let mut queue = index.automatic_queue(&[], &[])?;
    let mut order = Vec::new();
    let mut modules = 0;
    let mut logical = Vec::new();
    let mut stmt = db.prepare(
        "SELECT d.input,count(r.symbol),count(r.module) FROM code_filled d
        JOIN code_ref r USING(input) WHERE r.chunk IS NULL GROUP BY d.seq,d.input ORDER BY d.seq",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        order.push(row.get::<_, i64>(0)?);
        logical.push(row.get::<_, i64>(1)? as usize);
        if row.get::<_, i64>(2)? > 0 {
            modules = order.len();
        }
    }
    ensure!(order.len() == queue.backlog() && modules > 0);
    let goal = (9 * logical.iter().sum::<usize>()).div_ceil(10);
    let mut covered = 0;
    let mut n = 0;
    while covered < goal || n < modules {
        covered += logical[n];
        n += 1;
    }
    ensure!(n < order.len());
    queue.replay_first(&order)?;
    let prefix = fill(&mut queue, &client, &order[..n])?;
    let prefix_ms = ms(start);
    ensure!(queue.work().brief.committed_rows == covered && queue.work().module.remaining == 0);
    let start = Instant::now();
    let tail = fill(&mut queue, &client, &order[n..])?;
    let tail_ms = ms(start);
    ensure!(queue.depths().summary_open() == 0);
    db.execute(
        "INSERT INTO deferred SELECT value FROM json_each(?)",
        [serde_json::to_string(&order[n..])?],
    )?;
    println!(
        "{}",
        json!({"prefix":prefix,"tail":tail,"prefix_ms":prefix_ms,"tail_ms":tail_ms,"covered":covered,"symbols":logical.iter().sum::<usize>()})
    );

    let mut paid = HashSet::new();
    for arm in ["full", "cut", "online"] {
        if arm == "cut" {
            ensure!(
                db.execute(
                    "UPDATE temp.code_vector SET vector=NULL WHERE id IN deferred",
                    []
                )? == tail.inputs
            );
        }
        let setup = Instant::now();
        if arm == "online" {
            queue = index.automatic_queue(&[], &[])?;
            ensure!(queue.backlog() == tail.inputs);
        }
        let setup_ms = if arm == "online" { ms(setup) } else { 0. };
        for (id, query) in queries.iter().enumerate() {
            let query_cost = Mutex::new(Cost::default());
            let encode = |port, text: &str| {
                ensure!(port == 18885);
                let t = Instant::now();
                let (mut v, tokens) = encode_measured(&client, port, &[text])?;
                let mut cost = query_cost.lock().unwrap();
                cost.infer_ms += ms(t);
                cost.inputs += 1;
                cost.tokens += tokens.context("query usage")?;
                v.pop().context("empty query vector")
            };
            let search = || -> Result<Results> {
                let r = CodeIndex::new(&db, &project)
                    .with_query_encoder(&encode)
                    .search(query, 12, true, &[])?;
                ensure!(
                    r.semantic && !r.offline && !r.literal_only && r.stale.is_empty(),
                    "invalid search {arm} {id}"
                );
                Ok(r)
            };
            let t = Instant::now();
            let mut result = search()?;
            let mut reused = 0;
            let mut wait_ms = 0.;
            let mut demand = Cost::default();
            if arm == "online" {
                let wait = Instant::now();
                let mut ids = candidates(
                    &db,
                    &project,
                    result.hits.iter().map(|h| h.location.path.as_str()),
                )?;
                let proposed = ids.len();
                ids.retain(|i| paid.insert(*i));
                reused = proposed - ids.len();
                if !ids.is_empty() {
                    queue.replay_first(&ids)?;
                    demand = fill(&mut queue, &client, &ids)?;
                }
                wait_ms = ms(wait);
                if !ids.is_empty() {
                    result = search()?;
                }
            }
            let elapsed = ms(t);
            let hits = result
                .hits
                .iter()
                .map(|h| {
                    let l = &h.location;
                    (&l.path, &l.name, l.start)
                })
                .collect::<Vec<_>>();
            println!(
                "{}",
                json!({"arm":arm,"id":id+1,"ms":elapsed,"wait_ms":wait_ms,"reused":reused,"demand":demand,"query":query_cost.into_inner().unwrap(),"hits":hits,"setup_ms":if id==0 {setup_ms} else {0.}})
            );
        }
    }
    ensure!(paid.len() + queue.backlog() == tail.inputs);
    Ok(())
}

#[test]
fn demand_caps_distinct_files_and_inputs_before_cross_query_reuse() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE code_file(id,path,project);
        CREATE TABLE code_symbol(id,file);
        CREATE TABLE code_ref(symbol,input);
        CREATE TABLE deferred(input);
        WITH RECURSIVE nums(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM nums WHERE n<9)
        INSERT INTO code_file SELECT n,cast(n as text),'current' FROM nums;
        INSERT INTO code_file VALUES(10,'1','unrelated');
        WITH RECURSIVE nums(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM nums WHERE n<40)
        INSERT INTO code_symbol SELECT n,1 FROM nums;
        INSERT INTO code_symbol SELECT id+40,id FROM code_file WHERE id>1;
        INSERT INTO code_ref SELECT id, CASE WHEN id=42 THEN 2 ELSE id END FROM code_symbol;
        INSERT INTO deferred SELECT DISTINCT input FROM code_ref WHERE input>1;",
    )?;
    let ids = candidates(
        &db,
        "current",
        ["1", "1", "2", "3", "4", "5", "6", "7", "8", "9"].into_iter(),
    )?;
    assert_eq!(ids, (2..=33).chain(43..=48).collect::<Vec<_>>());
    Ok(())
}
