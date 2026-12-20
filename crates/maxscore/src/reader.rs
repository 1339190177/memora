//! A connection owner may keep one lazy dictionary across requests. No source,
//! user queries, negative lookups or search results are retained.
use crate::{
    block::{Blocks, Counts, Method},
    store::{FORMAT, SHARD},
    tokenize::Porter,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, sync::Mutex};

#[derive(Default)]
pub struct Cache(Mutex<Option<Snapshot>>);

struct Snapshot {
    revision: [u8; 16],
    corpora: [Option<Corpus>; 2],
}

struct Corpus {
    rows: Vec<(i64, f64)>,
    ranges: HashMap<i64, std::ops::Range<usize>>,
    blocks: Blocks,
    freq: Vec<u32>,
}

impl Cache {
    // The caller holds a read transaction through candidate hydration and
    // graph expansion. A writer that doesn't maintain the accelerator still
    // invalidates it through the dirty triggers in the same SQLite commit.
    pub fn rank(
        &self,
        db: &Connection,
        passages: bool,
        query: &str,
        k: usize,
    ) -> Result<Option<Vec<(i64, f64)>>> {
        ensure!(!db.is_autocommit(), "MAXSCORE requires a read snapshot");
        if !db
            .prepare_cached(
                "SELECT 1 FROM sqlite_schema WHERE name='code_max_meta' AND type='table'",
            )?
            .exists([])?
        {
            return Ok(None);
        }
        let revision = db
            .prepare_cached(
                "SELECT revision FROM code_max_meta
                WHERE id=1 AND format=? AND NOT EXISTS(SELECT 1 FROM code_max_dirty)",
            )?
            .query_row([FORMAT], |r| r.get::<_, [u8; 16]>(0))
            .optional()?;
        let Some(revision) = revision else {
            return Ok(None);
        };
        // The unrestricted single-token OR is the only expression whose
        // phrase document frequencies are those of the stored postings.
        let porter = Porter::new()?;
        let mut terms = Vec::new();
        for clause in query.split(" OR ") {
            let Some(word) = clause
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .filter(|s| !s.contains('"'))
            else {
                return Ok(None);
            };
            let mut tokens = porter.tokens(word, true)?;
            if tokens.len() != 1 {
                return Ok(None);
            }
            terms.push(tokens.pop().unwrap().text);
        }
        let mut guard = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("MAXSCORE cache poisoned"))?;
        if guard.as_ref().is_none_or(|s| s.revision != revision) {
            *guard = Some(Snapshot {
                revision,
                corpora: [None, None],
            });
        }
        let slot = &mut guard.as_mut().unwrap().corpora[usize::from(passages)];
        let kind = i64::from(passages);
        if slot.is_none() {
            *slot = Some(Corpus::load(db, kind)?);
        }
        let corpus = slot.as_mut().unwrap();
        let refs = terms.iter().map(String::as_str).collect::<Vec<_>>();
        corpus.fill(db, kind, &refs)?;
        Ok(Some(corpus.blocks.rank(
            &corpus.rows,
            &refs,
            k,
            Method::MaxScore,
            &mut Counts::default(),
        )))
    }
}

impl Corpus {
    fn load(db: &Connection, kind: i64) -> Result<Self> {
        let mut stmt =
            db.prepare_cached("SELECT part,data FROM code_max_rows WHERE kind=? ORDER BY part")?;
        let mut records = stmt.query([kind])?;
        let mut rows = Vec::new();
        let mut ranges = HashMap::new();
        let mut total = 0u64;
        while let Some(record) = records.next()? {
            let part = record.get::<_, i64>(0)?;
            let data = record.get_ref(1)?.as_blob()?;
            ensure!(
                data.len().is_multiple_of(12) && data.len() / 12 <= SHARD as usize,
                "invalid document shard"
            );
            let start = rows.len();
            for item in data.as_chunks::<12>().0 {
                let id = i64::from_le_bytes(item[..8].try_into()?);
                let length = u32::from_le_bytes(item[8..].try_into()?);
                ensure!(
                    id / SHARD == part && rows.last().is_none_or(|&(prev, _)| prev < id),
                    "invalid row order"
                );
                total += u64::from(length);
                rows.push((id, f64::from(length)));
            }
            ranges.insert(part, start..rows.len());
        }
        ensure!(u32::try_from(rows.len()).is_ok(), "too many documents");
        let avg = total as f64 / rows.len() as f64;
        for (_, length) in &mut rows {
            *length = crate::aligned::norm(*length, avg);
        }
        Ok(Self {
            freq: vec![0; rows.len()],
            rows,
            ranges,
            blocks: Blocks::default(),
        })
    }

    fn fill(&mut self, db: &Connection, kind: i64, terms: &[&str]) -> Result<()> {
        let mut select = db.prepare_cached(
            "SELECT part,data FROM code_max_terms WHERE kind=? AND term=? ORDER BY part",
        )?;
        let mut docs = Vec::new();
        for &term in terms {
            let key = term.as_bytes();
            if self.blocks.contains(key) {
                continue;
            }
            docs.clear();
            let mut records = select.query(params![kind, key])?;
            while let Some(record) = records.next()? {
                let part = record.get::<_, i64>(0)?;
                let range = self
                    .ranges
                    .get(&part)
                    .context("posting without document shard")?;
                let data = record.get_ref(1)?.as_blob()?;
                ensure!(data.len().is_multiple_of(6), "truncated posting");
                for item in data.as_chunks::<6>().0 {
                    let d = range.start + usize::from(u16::from_le_bytes(item[..2].try_into()?));
                    let tf = u32::from_le_bytes(item[2..].try_into()?);
                    ensure!(
                        range.contains(&d)
                            && tf > 0
                            && docs.last().is_none_or(|&prev| prev < d as u32),
                        "invalid posting"
                    );
                    docs.push(d as u32);
                    self.freq[d] = tf;
                }
            }
            self.blocks.insert(key, &self.rows, &docs, &self.freq);
        }
        Ok(())
    }
}
