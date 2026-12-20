use memora_maxscore::{aligned, block, tokenize};
mod audit;
mod corpus;
mod prune;
mod wand;
use anyhow::{Context, Result, ensure};
use corpus::{Document, TABLES};
use memora_code::{CodeIndex, benchmark_expression};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::Path,
    time::Instant,
};
use wand::{Layout, Mode};

const LIMITS: [usize; 2] = [150, 600];

struct Case<'a> {
    id: &'a str,
    lang: &'a str,
    target: &'a str,
    symbol: &'a str,
    start: usize,
    end: usize,
    query: &'a str,
    expression: String,
}

fn cases(tsv: &str) -> Result<Vec<Case<'_>>> {
    let mut lines = tsv.lines();
    let names = lines
        .next()
        .context("missing header")?
        .split('\t')
        .collect::<Vec<_>>();
    let mut out = vec![];
    for line in lines {
        let row = names
            .iter()
            .copied()
            .zip(line.split('\t'))
            .collect::<HashMap<_, _>>();
        let get = |name| row.get(name).copied().context("missing TSV field");
        let query = get("query")?;
        let expression = benchmark_expression(query);
        ensure!(!expression.is_empty(), "empty lexical query");
        out.push(Case {
            id: get("id")?,
            lang: get("lang")?,
            target: get("path")?,
            symbol: get("symbol")?,
            start: get("line")?.parse()?,
            end: get("end")?.parse()?,
            query,
            expression,
        });
    }
    ensure!(!out.is_empty(), "no cases");
    Ok(out)
}

fn bytes(path: &Path) -> Result<u64> {
    if path.is_file() {
        return Ok(path.metadata()?.len());
    }
    let mut n = 0;
    for entry in fs::read_dir(path)? {
        n += bytes(&entry?.path())?;
    }
    Ok(n)
}

fn build(root: &Path, docs: &[Vec<Document>; 2], round: usize) -> Result<()> {
    let mut order = ["fts", "wand", "length", "aligned"];
    order.rotate_left(round % 4);
    for name in order {
        let path = root.join(name);
        let start = Instant::now();
        if name.starts_with("fts") {
            corpus::build(&path, docs, name == "fts")?;
        } else {
            fs::create_dir(&path)?;
            for (table, rows) in TABLES.iter().zip(docs) {
                let layout = match name {
                    "wand" => Layout::Native,
                    "length" => Layout::Length,
                    "aligned" => Layout::Porter,
                    _ => unreachable!(),
                };
                wand::build(&path.join(table), rows, layout)?;
            }
        }
        let ms = start.elapsed().as_secs_f64() * 1000.;
        println!(
            "{}",
            json!({
                "phase": "build",
                "engine": name,
                "round": round,
                "ms": ms,
                "bytes": bytes(&path)?,
            })
        );
    }
    Ok(())
}

type Paths = HashMap<i64, String>;
fn paths(db: &Connection, passage: bool) -> Result<Paths> {
    let sql = if passage {
        "SELECT c.id,f.path FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file"
    } else {
        "SELECT s.id,f.path FROM code_symbol s JOIN code_file f ON f.id=s.file"
    };
    Ok(db
        .prepare(sql)?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn file_rank<'a>(files: impl Iterator<Item = &'a str>, target: &str) -> Option<usize> {
    let mut seen = HashSet::new();
    files
        .filter(|s| seen.insert(*s))
        .position(|s| s == target)
        .map(|i| i + 1)
}

fn open(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

// Replay the actual persisted shards with production cutoffs as well as an
// unlimited heap. Check both rowids and the exact FTS5 score bits.
fn audit_live(db: &Connection, questions: &[Case<'_>]) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let cache = memora_maxscore::Cache::default();
    let mut total = 0;
    for case in questions {
        for (i, table) in TABLES.iter().enumerate() {
            let expected = audit::reference(&tx, table, &case.expression)?;
            for limit in [LIMITS[i], usize::MAX] {
                let actual = cache
                    .rank(&tx, i == 1, &case.expression, limit)?
                    .context("unexpected FTS5 fallback")?;
                ensure!(
                    actual.len() == limit.min(expected.len())
                        && actual
                            .iter()
                            .zip(&expected)
                            .all(|(a, b)| a.0 == b.0 && a.1.to_bits() == b.1.to_bits()),
                    "live score or order mismatch on {} {table} k={limit}",
                    case.id
                );
            }
            total += expected.len();
        }
    }
    println!(
        "{} cases, {total} matching rows, all ordered scores equal",
        questions.len()
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if args.len() == 4 && args[3] == "--audit-live" {
        return audit_live(
            &open(Path::new(&args[1]))?,
            &cases(&fs::read_to_string(&args[2])?)?,
        );
    }
    ensure!(
        args.len() == 6
            || (args.len() == 7 && matches!(args[6].as_str(), "--prune" | "--pipeline")),
        "usage: memora-wand-bench SOURCE_DB CASES.tsv NEW_DIR BUILD_ROUNDS SEARCH_ROUNDS [--prune|--pipeline]"
    );
    let db = open(Path::new(&args[1]))?;
    let tsv = fs::read_to_string(&args[2])?;
    let questions = cases(&tsv)?;
    let root = Path::new(&args[3]);
    let builds = args[4].parse::<usize>()?;
    let rounds = args[5].parse::<usize>()?;
    ensure!(builds > 0 && rounds > 0, "positive rounds required");
    let project: String =
        db.query_row("SELECT project FROM code_file LIMIT 1", [], |r| r.get(0))?;
    let projects: i64 = db.query_row("SELECT count(DISTINCT project) FROM code_file", [], |r| {
        r.get(0)
    })?;
    ensure!(projects == 1, "single project required");
    for table in ["code_symbol", "code_chunk"] {
        ensure!(
            !db.prepare(&format!(
                "SELECT 1 FROM {table} WHERE fts IS NOT NULL LIMIT 1"
            ))?
            .exists([])?,
            "shared FTS documents require remapping"
        );
    }
    let files = [paths(&db, false)?, paths(&db, true)?];
    let docs = [corpus::load(&db, TABLES[0])?, corpus::load(&db, TABLES[1])?];
    for i in 0..2 {
        ensure!(
            docs[i].len() == files[i].len() && docs[i].iter().all(|r| files[i].contains_key(&r.id)),
            "snapshot IDs differ"
        );
    }
    println!(
        "{}",
        json!({
            "phase": "snapshot",
            "definitions": docs[0].len(),
            "passages": docs[1].len(),
            "cases": questions.len(),
            "sqlite": rusqlite::version(),
        })
    );
    if args.get(6).is_some_and(|arg| arg == "--pipeline") {
        return prune::pipeline(&db, &project, &questions, root, docs, rounds);
    }
    fs::create_dir(root)?;
    if args.len() == 7 {
        return prune::run(&db, &project, &questions, root, docs, builds, rounds);
    }
    for i in 0..builds {
        let dir = root.join(i.to_string());
        fs::create_dir(&dir)?;
        build(&dir, &docs, i)?;
    }
    drop(docs);
    let last = root.join((builds - 1).to_string());
    let fts = open(&last.join("fts"))?;
    let load = |name: &str, layout: Layout| -> Result<wand::Engine> {
        let root = last.join(name);
        Ok(wand::Engine {
            defs: wand::Corpus::open(&root.join(TABLES[0]), layout)?,
            passages: wand::Corpus::open(&root.join(TABLES[1]), layout)?,
            mode: Mode::Wand,
        })
    };
    let mut native = load("wand", Layout::Native)?;
    let mut length = load("length", Layout::Length)?;
    let mut porter = load("aligned", Layout::Porter)?;
    const NAMES: [&str; 6] = ["fts", "wand", "exhaustive", "porter", "score", "aligned"];
    let trace = env::var_os("MEMORA_WAND_PROBE").is_some();
    // Round zero is an unreported warm-up. Rotate engine order per question.
    for round in 0..=rounds {
        for (i, c) in questions.iter().enumerate() {
            let mut order = [0, 1, 2, 3, 4, 5];
            order.rotate_left((i + round) % NAMES.len());
            let mut rankings: [Option<[Vec<i64>; 2]>; 6] = Default::default();
            let mut payloads: [serde_json::Value; 6] = Default::default();
            for which in order {
                let name = NAMES[which];
                let (engine, mode) = match name {
                    "fts" | "wand" => (&mut native, Mode::Wand),
                    "exhaustive" => (&mut native, Mode::Exhaustive),
                    "porter" => (&mut porter, Mode::Wand),
                    "score" => (&mut length, Mode::Aligned),
                    "aligned" => (&mut porter, Mode::Aligned),
                    _ => unreachable!(),
                };
                engine.mode = mode;
                let mut ids = [vec![], vec![]];
                let mut raw_ms = [0.; 2];
                let mut ranks = [None; 2];
                for j in 0..2 {
                    if trace {
                        eprintln!("QUERY {round} {} {name} {}", c.id, TABLES[j]);
                    }
                    let start = Instant::now();
                    ids[j] = if which == 0 {
                        corpus::rank(&fts, TABLES[j], &c.expression, LIMITS[j])?
                    } else {
                        let index = if j == 0 {
                            &engine.defs
                        } else {
                            &engine.passages
                        };
                        index.search(&c.expression, LIMITS[j], mode)?
                    };
                    raw_ms[j] = start.elapsed().as_secs_f64() * 1000.;
                    ranks[j] = file_rank(ids[j].iter().map(|id| files[j][id].as_str()), c.target);
                }
                rankings[which] = Some(ids);
                if trace {
                    eprintln!("QUERY {round} {} {name} pipeline", c.id);
                }
                let mut index = CodeIndex::new(&db, &project);
                if which != 0 {
                    index = index.with_lexical_bench(engine);
                }
                let start = Instant::now();
                let result = index.search(c.query, 12, false, &[])?;
                let ms = start.elapsed().as_secs_f64() * 1000.;
                ensure!(
                    !result.literal_only && !result.semantic && result.stale.is_empty(),
                    "stale or nonlexical result"
                );
                let rank = file_rank(
                    result.hits.iter().map(|h| h.location.path.as_str()),
                    c.target,
                );
                let symbol_rank = result
                    .hits
                    .iter()
                    .position(|h| {
                        let loc = &h.location;
                        loc.path == c.target
                            && loc.name == c.symbol
                            && loc.start <= c.end
                            && loc.end >= c.start
                    })
                    .map(|i| i + 1);
                payloads[which] = serde_json::to_value(&result)?;
                if round > 0 {
                    println!(
                        "{}",
                        json!({
                            "phase": "query",
                            "round": round,
                            "id": c.id,
                            "lang": c.lang,
                            "engine": name,
                            "ms": ms,
                            "def_ms": raw_ms[0],
                            "passage_ms": raw_ms[1],
                            "def_rank": ranks[0],
                            "passage_rank": ranks[1],
                            "rank": rank,
                            "symbol_rank": symbol_rank,
                        })
                    );
                }
            }
            if round > 0 {
                let baseline = rankings[0].as_ref().unwrap();
                let aligned = rankings[5].as_ref().unwrap();
                let fast = rankings[1].as_ref().unwrap();
                let slow = rankings[2].as_ref().unwrap();
                let same = |j: usize| {
                    fast[j].iter().collect::<HashSet<_>>() == slow[j].iter().collect::<HashSet<_>>()
                };
                println!(
                    "{}",
                    json!({
                        "phase": "verify",
                        "round": round,
                        "id": c.id,
                        "defs": fast[0] == slow[0],
                        "passages": fast[1] == slow[1],
                        "def_set": same(0),
                        "passage_set": same(1),
                        "pipeline": payloads[1] == payloads[2],
                        "aligned_defs": baseline[0] == aligned[0],
                        "aligned_passages": baseline[1] == aligned[1],
                        "aligned_pipeline": payloads[0] == payloads[5],
                        "score_pipeline": payloads[0] == payloads[4],
                        "porter_pipeline": payloads[0] == payloads[3],
                    })
                );
            }
        }
    }
    for c in &questions {
        let audit = audit::Audit {
            id: c.id,
            main: &c.expression,
            engine: &porter,
            db: &fts,
            calls: Default::default(),
        };
        let _ = CodeIndex::new(&db, &project)
            .with_lexical_bench(&audit)
            .search(c.query, 12, false, &[])?;
        ensure!(audit.calls.get() > 0, "empty lexical audit");
    }
    Ok(())
}
