//! Separate, untimed replay. Compare even rows below the production cutoff.
use crate::{TABLES, wand::Engine};
use anyhow::Result;
use memora_code::LexicalBench;
use rusqlite::Connection;
use serde_json::json;
use std::cell::Cell;

pub struct Audit<'a> {
    pub id: &'a str,
    pub main: &'a str,
    pub engine: &'a Engine,
    pub db: &'a Connection,
    pub calls: Cell<usize>,
}

pub fn reference(db: &Connection, table: &str, q: &str) -> Result<Vec<(i64, f64)>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT rowid,bm25({table},8,3,1) FROM {table} WHERE {table} MATCH ? ORDER BY 2,1"
    ))?;
    Ok(stmt
        .query_map([q], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

impl LexicalBench for Audit<'_> {
    fn rank(&self, passages: bool, expression: &str, limit: usize) -> Result<Vec<i64>> {
        let index = if passages {
            &self.engine.passages
        } else {
            &self.engine.defs
        };
        let table = TABLES[usize::from(passages)];
        let actual = index.scores(expression, usize::MAX)?;
        let expected = reference(self.db, table, expression)?;
        let order = actual.iter().map(|x| x.0).eq(expected.iter().map(|x| x.0));
        let delta = order.then(|| {
            actual
                .iter()
                .zip(&expected)
                .map(|(a, b)| (a.1 - b.1).abs())
                .fold(0.0, f64::max)
        });
        self.calls.set(self.calls.get() + 1);
        println!(
            "{}",
            json!({
                "phase":"audit","id":self.id,"call":self.calls.get(),"table":table,
                "main":expression==self.main,"expected":expected.len(),"actual":actual.len(),
                "ordered":order,"max_delta":delta,"equal":actual==expected
            })
        );
        Ok(actual.into_iter().take(limit).map(|x| x.0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        corpus::{self, Document},
        wand::{self, Corpus, Layout},
    };

    fn row(id: i64, text: [&str; 3]) -> Document {
        Document {
            id,
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn exact_scores_match_fts_across_fields_and_body_constraints() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("aligned");
        let db = tmp.path().join("fts");
        let long = "common ".repeat(400);
        let docs = [
            vec![
                row(70, ["running", "src/Café.rs", "walked run run common 中文"]),
                row(8, ["runners", "src/run", "running common"]),
                row(52, ["red blue", "src", "red blue red blue common"]),
                row(15, ["blue", "other", "blue red common"]),
                row(21, ["common", "src", &long]),
                row(44, ["", "", "red red red common"]),
                row(7, ["", "", "red red red common"]),
                row(28, ["", "", ""]),
            ],
            vec![],
        ];
        corpus::build(&db, &docs, true)?;
        wand::build(&dir, &docs[0], Layout::Porter)?;
        let db = Connection::open(db)?;
        let index = Corpus::open(&dir, Layout::Porter)?;
        for q in [
            r#""run" OR "running" OR "cafe" OR "中文""#,
            r#""common""#,
            r#""red blue" OR "walk""#,
            r#"body : ("red red" OR "run")"#,
            r#"body : (("red" AND "blue") OR "common")"#,
            r#"body : ("blue red" OR "run run")"#,
            r#""missing""#,
        ] {
            let expected = reference(&db, TABLES[0], q)?;
            let actual = index.scores(q, usize::MAX)?;
            assert_eq!(actual, expected, "{q}");
            assert_eq!(
                index.scores(q, 1)?,
                expected[..expected.len().min(1)],
                "{q}"
            );
        }
        Ok(())
    }

    #[test]
    fn block_boundaries_and_nonmonotonic_ids() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("aligned");
        let db = tmp.path().join("fts");
        let docs = [
            (1..=257)
                .rev()
                .map(|i| {
                    row(
                        i * 5,
                        [
                            "shared",
                            if i <= 128 { "exact" } else { "" },
                            if i <= 256 { "twice" } else { "" },
                        ],
                    )
                })
                .collect(),
            vec![],
        ];
        corpus::build(&db, &docs, true)?;
        wand::build(&dir, &docs[0], Layout::Porter)?;
        let db = Connection::open(db)?;
        let index = Corpus::open(&dir, Layout::Porter)?;
        let q = r#""shared" OR "exact" OR "twice""#;
        let expected = reference(&db, TABLES[0], q)?;
        for k in [0, 1, 128, 150, 256, 257, 600] {
            assert_eq!(index.scores(q, k)?, expected[..k.min(expected.len())]);
        }
        Ok(())
    }
}
