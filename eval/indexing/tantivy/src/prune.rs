//! Separate evaluation path so the original native and aligned experiments
//! remain reproducible. Audit and timings deliberately use separate passes.
use super::{Case, Document, LIMITS, TABLES, bytes, corpus, file_rank, open};
use crate::{
    audit,
    block::{Blocks, Counts, Method},
    wand::{self, Corpus, Layout},
};
use anyhow::{Result, ensure};
use memora_code::{CodeIndex, LexicalBench};
use rusqlite::Connection;
use serde_json::json;
use std::{path::Path, time::Instant};

const MODES: [(&str, Option<Method>); 5] = [
    ("fts", None),
    ("aligned", None),
    ("scan", Some(Method::Scan)),
    ("bmw", Some(Method::Wand)),
    ("maxscore", Some(Method::MaxScore)),
];
type Ranking = Vec<(i64, f64)>;

struct Index {
    corpus: Corpus,
    blocks: Blocks,
}
impl Index {
    fn open(path: &Path) -> Result<Self> {
        let corpus = Corpus::open(path, Layout::Porter)?;
        let blocks = Blocks::build(corpus.stats()?)?;
        Ok(Self { corpus, blocks })
    }
    fn rank(&self, q: &str, k: usize, mode: Option<Method>) -> Result<(Ranking, Counts)> {
        let mut counts = Counts::default();
        if let Some(method) = mode {
            if let Some(terms) = self.corpus.terms(q)? {
                let refs = terms.iter().map(String::as_str).collect::<Vec<_>>();
                let hits =
                    self.blocks
                        .rank(&self.corpus.stats()?.rows, &refs, k, method, &mut counts);
                return Ok((hits, counts));
            }
            counts.fallback = true;
        }
        Ok((self.corpus.scores(q, k)?, counts))
    }
}

struct Reader<'a> {
    indexes: &'a [Index; 2],
    mode: Option<Method>,
    audit: Option<(&'a Connection, &'a Case<'a>)>,
}

fn identical(a: &[(i64, f64)], b: &[(i64, f64)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.0 == y.0 && x.1.to_bits() == y.1.to_bits())
}

impl LexicalBench for Reader<'_> {
    fn rank(&self, passages: bool, q: &str, k: usize) -> Result<Vec<i64>> {
        let i = usize::from(passages);
        let index = &self.indexes[i];
        if let Some((db, case)) = self.audit {
            let expected = audit::reference(db, TABLES[i], q)?;
            let all = index.corpus.scores(q, usize::MAX)?;
            ensure!(
                identical(&all, &expected),
                "aligned mismatch {} {}",
                case.id,
                TABLES[i]
            );
            for (name, method) in &MODES[2..] {
                let mut limits = vec![1, 10, k, 1000, usize::MAX];
                limits.sort_unstable();
                limits.dedup();
                for limit in limits {
                    let (hits, c) = index.rank(q, limit, *method)?;
                    let reference = &expected[..expected.len().min(limit)];
                    ensure!(
                        identical(&hits, reference),
                        "score or order mismatch {} {} {name} K={limit}",
                        case.id,
                        TABLES[i]
                    );
                    println!(
                        "{}",
                        json!({
                            "phase":"audit","id":case.id,"engine":name,"table":TABLES[i],
                            "main":q==case.expression,"limit":if limit==usize::MAX {0}else{limit},
                            "production":limit==k,"matches":expected.len(),"checked":hits.len(),
                            "fallback":c.fallback,"windows":c.windows,"skipped":c.skipped,
                            "scored":c.scored,"pivots":c.pivots,"optional":c.nonessential
                        })
                    );
                }
            }
            return Ok(all.into_iter().take(k).map(|hit| hit.0).collect());
        }
        Ok(index
            .rank(q, k, self.mode)?
            .0
            .into_iter()
            .map(|hit| hit.0)
            .collect())
    }
}

pub fn run(
    db: &Connection,
    project: &str,
    cases: &[Case<'_>],
    root: &Path,
    docs: [Vec<Document>; 2],
    builds: usize,
    rounds: usize,
) -> Result<()> {
    let mut last = None;
    for round in 0..builds {
        let dir = root.join(round.to_string());
        std::fs::create_dir(&dir)?;
        let mut order = ["fts", "aligned"];
        order.rotate_left(round % 2);
        for name in order {
            let path = dir.join(name);
            let start = Instant::now();
            if name == "fts" {
                corpus::build(&path, &docs, true)?;
            } else {
                std::fs::create_dir(&path)?;
                for (table, rows) in TABLES.iter().zip(&docs) {
                    wand::build(&path.join(table), rows, Layout::Porter)?;
                }
            }
            let ms = start.elapsed().as_secs_f64() * 1000.;
            println!(
                "{}",
                json!({"phase":"build","round":round,"engine":name,"ms":ms,"bytes":bytes(&path)?})
            );
        }
        let start = Instant::now();
        let load = |table: &str| Index::open(&dir.join("aligned").join(table));
        let indexes = [load(TABLES[0])?, load(TABLES[1])?];
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let size = indexes
            .iter()
            .map(|idx| idx.blocks.payload_bytes())
            .sum::<usize>();
        println!(
            "{}",
            json!({"phase":"build","round":round,"engine":"open_blocks","ms":ms,"bytes":size})
        );
        if round + 1 == builds {
            last = Some((open(&dir.join("fts"))?, indexes));
        }
    }
    drop(docs);
    let (fts, indexes) = last.unwrap();
    for round in 0..=rounds {
        for (n, case) in cases.iter().enumerate() {
            let mut order = MODES;
            order.rotate_left((round + n) % MODES.len());
            let mut previous = None;
            for (name, mode) in order {
                let reader = Reader {
                    indexes: &indexes,
                    mode,
                    audit: None,
                };
                let mut index = CodeIndex::new(db, project);
                if name != "fts" {
                    index = index.with_lexical_bench(&reader);
                }
                let mut ids = [vec![], vec![]];
                let mut ms = [0.; 2];
                for i in 0..2 {
                    let start = Instant::now();
                    ids[i] = if name == "fts" {
                        corpus::rank(&fts, TABLES[i], &case.expression, LIMITS[i])?
                    } else {
                        reader.rank(i == 1, &case.expression, LIMITS[i])?
                    };
                    ms[i] = start.elapsed().as_secs_f64() * 1000.;
                }
                let start = Instant::now();
                let result = index.search(case.query, 12, false, &[])?;
                let search_ms = start.elapsed().as_secs_f64() * 1000.;
                ensure!(
                    !result.literal_only && !result.semantic && result.stale.is_empty(),
                    "stale or nonlexical result"
                );
                let payload = (ids, serde_json::to_value(&result)?);
                if let Some(ref first) = previous {
                    ensure!(
                        first == &payload,
                        "raw or final result mismatch {} {name}",
                        case.id
                    );
                } else {
                    previous = Some(payload);
                }
                let rank = file_rank(
                    result.hits.iter().map(|h| h.location.path.as_str()),
                    case.target,
                );
                let symbol = result
                    .hits
                    .iter()
                    .position(|h| {
                        let loc = &h.location;
                        loc.path == case.target
                            && loc.name == case.symbol
                            && loc.start <= case.end
                            && loc.end >= case.start
                    })
                    .map(|i| i + 1);
                if round > 0 {
                    println!(
                        "{}",
                        json!({"phase":"query","round":round,"id":case.id,"lang":case.lang,"engine":name,
                        "def_ms":ms[0],"passage_ms":ms[1],"ms":search_ms,"rank":rank,"symbol_rank":symbol})
                    );
                }
            }
        }
    }
    // Vary K independently of the normal pipeline, without changing its
    // candidate budget. Pair both tables on the same in-memory layout.
    for round in 1..=rounds {
        for (i, case) in cases.iter().enumerate() {
            let mut methods = [MODES[2], MODES[3], MODES[4]];
            methods.rotate_left((round + i) % 3);
            let mut limits = [1, 10, 1000];
            limits.rotate_left((round + i) % 3);
            for k in limits {
                let mut previous = None;
                for (name, mode) in methods {
                    let start = Instant::now();
                    let a = indexes[0].rank(&case.expression, k, mode)?.0;
                    let b = indexes[1].rank(&case.expression, k, mode)?.0;
                    let ms = start.elapsed().as_secs_f64() * 1000.;
                    let pair = (a, b);
                    if let Some(ref first) = previous {
                        ensure!(first == &pair, "K sweep mismatch {} {name} {k}", case.id);
                    } else {
                        previous = Some(pair);
                    }
                    println!(
                        "{}",
                        json!({"phase":"sweep","id":case.id,"round":round,"engine":name,"k":k,"ms":ms})
                    );
                }
            }
        }
    }
    for case in cases {
        let reader = Reader {
            indexes: &indexes,
            mode: None,
            audit: Some((&fts, case)),
        };
        CodeIndex::new(db, project)
            .with_lexical_bench(&reader)
            .search(case.query, 12, false, &[])?;
    }
    println!(
        "{}",
        json!({"phase":"verified","rounds":rounds,"cases":cases.len()})
    );
    Ok(())
}

pub fn pipeline(
    db: &Connection,
    project: &str,
    cases: &[Case<'_>],
    root: &Path,
    docs: [Vec<Document>; 2],
    rounds: usize,
) -> Result<()> {
    // Rowids can be reused across different snapshots. Never open an
    // unrelated directory passed by the caller, even for a repeat run.
    std::fs::create_dir(root)?;
    for (name, rows) in TABLES.iter().zip(&docs) {
        wand::build(&root.join(name), rows, Layout::Porter)?;
    }
    drop(docs);
    let indexes = [
        Index::open(&root.join(TABLES[0]))?,
        Index::open(&root.join(TABLES[1]))?,
    ];
    let reader = Reader {
        indexes: &indexes,
        mode: Some(Method::MaxScore),
        audit: None,
    };
    let profile = std::env::var_os("MEMORA_INDEX_PROFILE").is_some();
    for round in 0..=rounds {
        for (i, c) in cases.iter().enumerate() {
            let mut order = ["fts", "maxscore"];
            order.rotate_left((round + i) % 2);
            let mut previous = None;
            for name in order {
                if profile {
                    eprintln!("PIPE\t{round}\t{}\t{name}", c.id);
                }
                let mut index = CodeIndex::new(db, project).with_benchmark_ranks();
                if name == "maxscore" {
                    index = index.with_lexical_bench(&reader);
                }
                let start = Instant::now();
                let result = index.search(c.query, 12, false, &[])?;
                let ms = start.elapsed().as_secs_f64() * 1000.;
                ensure!(
                    !result.literal_only && !result.semantic && result.stale.is_empty(),
                    "stale or nonlexical result"
                );
                let digest = result.benchmark_digest()?;
                if let Some(ref first) = previous {
                    ensure!(first == &digest, "rank or result differs {} {name}", c.id);
                } else {
                    previous = Some(digest.clone());
                }
                if round > 0 {
                    let rank = file_rank(
                        result.hits.iter().map(|h| h.location.path.as_str()),
                        c.target,
                    );
                    let symbol = result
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
                    println!(
                        "{}",
                        json!({"id":c.id,"lang":c.lang,"round":round,"engine":name,
                        "ms":ms,"rank":rank,"symbol_rank":symbol,"digest":digest})
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differential_blocks_ties_and_fallbacks() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = tmp.path().join("reference");
        let path = tmp.path().join("index");
        // Reversed IDs force later equal-score docs to displace earlier ones.
        // Vary field overlap, term density and document lengths deterministically.
        let mut seed = 91u32;
        let rows = (0..1027)
            .map(|i| {
                let mut text = [String::new(), String::new(), "common ".to_string()];
                for (f, value) in text.iter_mut().enumerate() {
                    for j in 0..17 {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        if seed.leading_zeros() as usize > (j % 5) + f {
                            value.push_str(&format!("t{j} "));
                        }
                    }
                }
                if i < 32 {
                    text[0].push_str("rare rare café ");
                }
                if i % 8 == 0 {
                    text[2].push_str("running tests ");
                }
                Document {
                    id: 10000 - 3 * i,
                    text,
                }
            })
            .collect::<Vec<_>>();
        let docs = [rows, vec![]];
        corpus::build(&db, &docs, true)?;
        wand::build(&path, &docs[0], Layout::Porter)?;
        let db = open(&db)?;
        let index = Index::open(&path)?;
        let mut queries = vec![
            r#""common""#.to_string(),
            r#""unknown""#.to_string(),
            r#""run" OR "running" OR "café" OR "common""#.to_string(),
            r#""rare" OR "common" OR "t0""#.to_string(),
        ];
        for width in [2, 3, 7, 8, 9, 16, 17, 31, 64] {
            queries.push(
                (0..width)
                    .map(|i| format!("\"t{}\"", i % 17))
                    .collect::<Vec<_>>()
                    .join(" OR "),
            );
        }
        let mut signals = [0; 3];
        for q in queries {
            let expected = audit::reference(&db, TABLES[0], &q)?;
            for k in [0, 1, 5, 10, 32, 127, 128, 129, 150, 600, 1027, usize::MAX] {
                for (name, method) in &MODES[2..] {
                    let (actual, c) = index.rank(&q, k, *method)?;
                    assert!(
                        identical(&actual, &expected[..k.min(expected.len())]),
                        "{q} {name} {k}"
                    );
                    assert!(!c.fallback);
                    signals[0] += c.skipped;
                    signals[1] += c.pivots;
                    signals[2] += c.nonessential;
                }
            }
        }
        assert!(signals.into_iter().all(|v| v > 0));
        for q in [
            r#"body : (("running" AND "tests") OR "common")"#,
            r#""running tests""#,
        ] {
            let expected = audit::reference(&db, TABLES[0], q)?;
            for (_, method) in &MODES[2..] {
                let (actual, c) = index.rank(q, 150, *method)?;
                assert!(c.fallback && identical(&actual, &expected[..150.min(expected.len())]));
            }
        }
        Ok(())
    }
}
