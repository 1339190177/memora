//! Read-only Pero replay. See eval/indexing/partial/README.md for the protocol.
use anyhow::{Result, ensure};
use memora_code::{CodeIndex, PartialBench};
use memora_model::{Embed, LlamaEmbed, Unit};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashMap, io, sync::Mutex, time::Instant};

#[derive(Deserialize)]
struct Case {
    query: String,
    path: String,
    symbol: String,
    line: usize,
}

// Only the connection-local reference table changes. A visible input exposes
// every alias, including symbols that share one physical embedding.
fn mask(db: &Connection, arm: &str) -> Result<i64> {
    db.execute_batch("DELETE FROM temp.code_ref; DELETE FROM visible;")?;
    match arm {
        "A" | "L" => return Ok(0),
        "T" | "TW" => {
            // Use the actual file summary as the one vector per file. Retain
            // the first definition as the return location for a matched file.
            db.execute_batch(
                "INSERT INTO temp.code_ref(id,scope,input,symbol)
                SELECT r.id,r.scope,r.input,first.symbol FROM main.code_ref r
                JOIN code_module m ON m.id=r.module JOIN first ON first.path=m.path",
            )?;
        }
        _ => {
            if let Some(percent) = arm.strip_prefix('P') {
                let n = percent.parse::<u32>()?;
                ensure!(n <= 100);
                db.execute(
                    "INSERT OR IGNORE INTO visible
                    SELECT r.input FROM code_filled d JOIN main.code_ref r USING(input)
                    WHERE r.symbol IS NOT NULL ORDER BY d.seq,r.id LIMIT
                    (SELECT count(symbol)*? / 100 FROM main.code_ref)",
                    [n],
                )?;
            } else if arm == "H" {
                db.execute_batch(
                    "INSERT OR IGNORE INTO visible
                    SELECT input FROM main.code_ref WHERE symbol IS NOT NULL",
                )?;
            } else if arm == "F" {
                db.execute_batch("INSERT INTO visible SELECT input FROM code_filled")?;
            } else {
                db.execute_batch(
                    "INSERT OR IGNORE INTO visible
                    SELECT input FROM main.code_ref JOIN first USING(symbol)",
                )?;
            }
            if !matches!(arm, "B" | "R" | "H") {
                db.execute_batch(
                    "INSERT OR IGNORE INTO visible
                    SELECT input FROM main.code_ref WHERE module IS NOT NULL",
                )?;
            }
            db.execute_batch(
                "INSERT INTO temp.code_ref SELECT r.* FROM main.code_ref r
                JOIN visible USING(input) WHERE r.chunk IS NULL",
            )?;
        }
    }
    Ok(
        db.query_row("SELECT count(DISTINCT input) FROM temp.code_ref", [], |r| {
            r.get(0)
        })?,
    )
}

fn on_demand(db: &Connection, paths: &[String]) -> Result<i64> {
    db.execute_batch("SAVEPOINT question; DELETE FROM extra;")?;
    for path in paths.iter().take(8) {
        db.execute(
            "INSERT OR IGNORE INTO extra
            SELECT r.input FROM code_file f JOIN code_symbol s ON s.file=f.id
            JOIN main.code_ref r ON r.symbol=s.id
            WHERE f.path=? AND r.input NOT IN visible ORDER BY s.id LIMIT 32",
            [path],
        )?;
    }
    db.execute_batch(
        "INSERT INTO temp.code_ref SELECT r.* FROM extra
        JOIN main.code_ref r USING(input) WHERE r.symbol IS NOT NULL",
    )?;
    Ok(db.query_row("SELECT count(*) FROM extra", [], |r| r.get(0))?)
}

fn prepare(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
        PRAGMA main.mmap_size=2147483648;
        BEGIN;
        CREATE TEMP TABLE first AS SELECT f.path, min(s.id) symbol
          FROM code_file f JOIN code_symbol s ON s.file=f.id GROUP BY f.id;
        CREATE TEMP TABLE visible(input INTEGER PRIMARY KEY);
        CREATE TEMP TABLE extra(input INTEGER PRIMARY KEY);
        CREATE TEMP TABLE code_ref AS SELECT * FROM main.code_ref WHERE 0;
        CREATE UNIQUE INDEX temp.by_symbol ON code_ref(symbol);
        CREATE UNIQUE INDEX temp.by_module ON code_ref(module);
        CREATE INDEX temp.by_scope ON code_ref(scope,input,symbol,chunk);",
    )?;
    Ok(())
}

// Priority experiments supply only the completed unique tail inputs. Replay
// their aliases against the same immutable embeddings used by P0.5.
fn priority_mask(db: &Connection, inputs: &[i64]) -> Result<i64> {
    db.execute_batch(
        "DELETE FROM temp.code_ref;
         DELETE FROM visible;
         INSERT INTO visible SELECT input FROM code_filled WHERE seq <=
            (SELECT max(seq) FROM code_filled JOIN main.code_ref USING(input) WHERE module IS NOT NULL);"
    )?;
    db.execute(
        "INSERT INTO visible SELECT value FROM json_each(?)",
        [serde_json::to_string(inputs)?],
    )?;
    db.execute_batch(
        "INSERT INTO temp.code_ref SELECT r.* FROM main.code_ref r
         JOIN visible USING(input) WHERE r.chunk IS NULL;",
    )?;
    let n = db.query_row("SELECT count(DISTINCT input) FROM temp.code_ref", [], |r| {
        r.get::<_, i64>(0)
    })?;
    ensure!(n == db.query_row("SELECT count(*) FROM visible", [], |r| r.get::<_, i64>(0))?);
    Ok(n)
}

fn main() -> Result<()> {
    let path = std::env::args().nth(1).expect("index.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    prepare(&db)?;
    let project: String = db.query_row("SELECT project FROM code_scope", [], |r| r.get(0))?;
    let cases: Vec<Case> = serde_json::from_reader(io::stdin())?;
    // Shards share a server. Keep one request in flight, as in the P0.5
    // control. Continuous batching changes rounding at the candidate cutoff.
    let plan_path = std::env::args().nth(2);
    let cache = Mutex::new(HashMap::<String, Vec<f32>>::new());
    let client = memora_model::client(10);
    let encode = |port, text: &str| {
        let mut cache = cache.lock().unwrap();
        if !cache.contains_key(text) {
            let lock = plan_path.as_ref().map(std::fs::File::open).transpose()?;
            if let Some(lock) = &lock {
                lock.lock()?;
            }
            let raw = LlamaEmbed::new(client.clone(), port)
                .embed(&[text])?
                .remove(0);
            cache.insert(text.to_owned(), raw);
        }
        Unit::new(cache[text].clone())
    };
    let mut prior: Vec<Vec<String>> = Vec::new();
    let plans: Vec<(String, Vec<i64>)> = match plan_path.as_ref() {
        Some(path) => serde_json::from_reader(std::fs::File::open(path)?)?,
        None => [
            "A", "L", "B", "C", "D", "T", "TW", "M", "X", "G", "W", "E", "P25", "P50", "P75",
            "P90", "P95", "F", "R", "H", "EW",
        ]
        .into_iter()
        .map(|arm| (arm.to_owned(), Vec::new()))
        .collect(),
    };
    for (arm, visible) in &plans {
        let arm = arm.as_str();
        let inputs = if arm.starts_with("tail-") {
            priority_mask(&db, visible)?
        } else {
            mask(&db, arm)?
        };
        let semantic = !matches!(arm, "A" | "L");
        ensure!(semantic == (inputs > 0));
        let index = CodeIndex::new(&db, &project)
            .with_query_encoder(&encode)
            .with_expansion(!matches!(arm, "A" | "B" | "C"))
            .with_partial_bench(PartialBench {
                wide_lexical: arm == "X",
                wide_graph: arm == "G",
                direct: arm == "M",
                layered: matches!(arm, "W" | "TW" | "EW"),
            });
        for (i, case) in cases.iter().enumerate() {
            let extra = if matches!(arm, "E" | "EW") {
                on_demand(&db, &prior[i])?
            } else {
                0
            };
            let start = Instant::now();
            let result = index.search(&case.query, 12, semantic, &[])?;
            let ms = start.elapsed().as_secs_f64() * 1000.;
            ensure!(
                result.semantic == semantic
                    && !result.offline
                    && !result.literal_only
                    && result.stale.is_empty(),
                "invalid search in {arm} case {}",
                i + 1
            );
            // Only grading sees the expected path, name and line. Capture
            // target visibility before rolling back on-demand references.
            let mut target = db.prepare_cached(
                "SELECT s.id,s.name,s.first_line
                FROM code_symbol s JOIN code_file f ON f.id=s.file
                WHERE f.project=? AND f.path=?",
            )?;
            let mut rows = target.query(params![project, case.path])?;
            let mut symbols = HashMap::new();
            while let Some(row) = rows.next()? {
                let name: String = row.get(1)?;
                symbols.insert(
                    row.get::<_, i64>(0)?,
                    name.rsplit("::").next() == Some(&case.symbol)
                        && row.get::<_, u32>(2)? as usize == case.line,
                );
            }
            ensure!(symbols.values().any(|s| *s), "missing label {}", i + 1);
            let mut embedded = false;
            let mut dense = None;
            for (&id, &matched) in &symbols {
                if matched {
                    embedded |= db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM temp.code_ref r JOIN code_vector v ON r.input=v.id
                         WHERE r.symbol=? AND v.vector IS NOT NULL)",
                        [id], |row| row.get::<_, bool>(0),
                    )?;
                    dense = dense.into_iter().chain(result.dense_rank(id)).min();
                }
            }
            if matches!(arm, "E" | "EW") {
                db.execute_batch("ROLLBACK TO question; RELEASE question;")?;
            }
            let shortlist = result
                .shortlist()
                .iter()
                .position(|id| symbols.get(id) == Some(&true));
            let file_shortlist = result
                .shortlist()
                .iter()
                .position(|id| symbols.contains_key(id));
            let candidates = result.candidates();
            let file_pre = candidates.iter().position(|id| symbols.contains_key(id));
            let symbol_pre = candidates
                .iter()
                .position(|id| symbols.get(id) == Some(&true));
            let mut files = Vec::new();
            let mut symbol = 0;
            for (j, hit) in result.hits.iter().enumerate() {
                let loc = &hit.location;
                if !files.contains(&loc.path) {
                    files.push(loc.path.clone());
                }
                if symbol == 0
                    && loc.path == case.path
                    && loc.name.rsplit("::").next() == Some(&case.symbol)
                    && loc.start == case.line
                {
                    symbol = j + 1;
                }
            }
            let rank = files.iter().position(|p| p == &case.path);
            if arm == "D" {
                prior.push(files);
            }
            println!(
                "{}",
                json!({"arm":arm,"id":i+1,"inputs":inputs,"extra":extra,
                "file":rank.map_or(0,|v|v+1),"symbol":symbol,"candidates":candidates.len(),
                "file_pre":file_pre.map_or(0,|v|v+1),"symbol_pre":symbol_pre.map_or(0,|v|v+1),
                "embedded":u8::from(embedded),"dense":dense.unwrap_or(0),
                "shortlist":shortlist.map_or(0,|v|v+1),"file_shortlist":file_shortlist.map_or(0,|v|v+1),"ms":ms})
            );
        }
        eprintln!("{arm} {inputs} inputs, {} queries", cases.len());
    }
    Ok(())
}

#[test]
fn masks_use_fill_order_share_aliases_and_isolate_demand() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE code_file(id,path);
         INSERT INTO code_file VALUES (1,'a'),(2,'b');
         CREATE TABLE code_symbol(id,file);
         INSERT INTO code_symbol VALUES (1,1),(2,1),(3,2),(4,2);
         CREATE TABLE code_module(id,path);
         INSERT INTO code_module VALUES (1,'a'),(2,'b'),(3,'dir');
         CREATE TABLE code_ref(id,scope,input,symbol,module,chunk);
         INSERT INTO code_ref VALUES
            (1,1,10,1,NULL,NULL),(2,1,20,2,NULL,NULL),
            (3,1,10,3,NULL,NULL),(4,1,40,4,NULL,NULL),
            (5,1,50,NULL,1,NULL),(6,1,60,NULL,2,NULL),(7,1,70,NULL,3,NULL),
            (8,1,80,NULL,NULL,1);
         CREATE TABLE code_filled(seq,input);
         INSERT INTO code_filled VALUES (1,40),(2,10),(3,20),(4,50),(5,60),(6,70);",
    )?;
    prepare(&db)?;
    let visible = || {
        db.query_row(
            "SELECT group_concat(input) FROM (SELECT input FROM temp.code_ref ORDER BY id)",
            [],
            |r| r.get::<_, String>(0),
        )
    };
    assert_eq!(mask(&db, "B")?, 1);
    assert_eq!(visible()?, "10,10");
    assert_eq!(mask(&db, "T")?, 2);
    assert_eq!(visible()?, "50,60");
    assert_eq!(mask(&db, "P25")?, 4);
    assert_eq!(visible()?, "40,50,60,70");
    assert_eq!(mask(&db, "D")?, 4);
    assert_eq!(on_demand(&db, &["a".into()])?, 1);
    assert_eq!(visible()?, "10,20,10,50,60,70");
    db.execute_batch("ROLLBACK TO question; RELEASE question;")?;
    assert_eq!(visible()?, "10,10,50,60,70");
    assert_eq!(mask(&db, "F")?, 6);
    assert_eq!(visible()?, "10,20,10,40,50,60,70");
    assert_eq!(
        db.query_row("SELECT count(*) FROM main.code_ref", [], |r| r
            .get::<_, i64>(0))?,
        8
    );
    Ok(())
}
