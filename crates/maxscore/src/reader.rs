//! A connection owner may keep one lazy dictionary across requests. No source,
//! user queries, negative lookups or search results are retained.
use crate::{
    block::{Blocks, Counts, Method},
    store::{FORMAT, SHARD},
    tokenize::Porter,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

#[derive(Default)]
pub struct Cache(Mutex<[Option<Corpus>; 2]>);

struct Previous {
    blocks: Blocks,
    // The old and new ordinal ranges of unchanged shards.
    ranges: Vec<(std::ops::Range<usize>, usize)>,
}

struct Corpus {
    revision: [u8; 16],
    previous: Option<Previous>,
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
        if !query.starts_with('"') {
            return Ok(None);
        }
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
        let slot = &mut guard[usize::from(passages)];
        let kind = i64::from(passages);
        if slot.as_ref().is_none_or(|old| old.revision != revision) {
            let mut dirty = HashSet::new();
            if let Some(old) = slot.as_mut()
                && db
                    .prepare_cached(
                        "SELECT 1 FROM sqlite_schema WHERE name='code_max_delta' AND type='table'",
                    )?
                    .exists([])?
            {
                let mut stmt = db.prepare_cached(
                    "SELECT kind,part FROM code_max_delta WHERE parent=? AND revision=?",
                )?;
                let mut delta = stmt.query(params![old.revision, revision])?;
                let mut adjacent = false;
                while let Some(r) = delta.next()? {
                    adjacent = true;
                    if r.get::<_, i64>(0)? == kind {
                        dirty.insert(r.get::<_, i64>(1)?);
                    }
                }
                if adjacent && dirty.is_empty() {
                    // Any lazy patch still refers to the *previous* delta.
                    old.previous = None;
                    old.revision = revision;
                }
            }
            if slot.as_ref().is_none_or(|old| old.revision != revision) {
                let mut next = Corpus::load(db, kind, revision)?;
                if let Some(old) = slot.take()
                    && !dirty.is_empty()
                {
                    let mut ranges = Vec::new();
                    for (part, range) in old.ranges {
                        if !dirty.contains(&part) {
                            let current =
                                next.ranges.get(&part).context("missing unchanged shard")?;
                            ensure!(current.len() == range.len(), "changed shard length");
                            ranges.push((range, current.start));
                        }
                    }
                    ranges.sort_unstable_by_key(|(r, _)| r.start);
                    next.previous = Some(Previous {
                        blocks: old.blocks,
                        ranges,
                    });
                }
                *slot = Some(next);
            }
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
    fn load(db: &Connection, kind: i64, revision: [u8; 16]) -> Result<Self> {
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
            revision,
            previous: None,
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
            let reused = self.previous.as_mut().is_some_and(|old| {
                let mut ranges = old.ranges.iter().peekable();
                old.blocks.take_postings(key, |old_doc, tf| {
                    while ranges.peek().is_some_and(|(r, _)| r.end <= old_doc) {
                        ranges.next();
                    }
                    if let Some(&(r, start)) = ranges.peek()
                        && r.contains(&old_doc)
                    {
                        let doc = *start + (old_doc - r.start);
                        self.freq[doc] = tf;
                        docs.push(doc as u32);
                    }
                })
            });
            let mut patch;
            let mut records = if reused {
                patch = db.prepare_cached(
                    "SELECT part,data FROM code_max_terms WHERE kind=?1 AND term=?2
                    AND part IN (SELECT part FROM code_max_delta WHERE kind=?1) ORDER BY part",
                )?;
                patch.query(params![kind, key])?
            } else {
                select.query(params![kind, key])?
            };
            let retained = docs.len();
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
                            && docs[retained..].last().is_none_or(|&prev| prev < d as u32),
                        "invalid posting"
                    );
                    docs.push(d as u32);
                    self.freq[d] = tf;
                }
            }
            if retained > 0 && docs.len() != retained {
                docs.sort_unstable();
            }
            self.blocks.insert(key, &self.rows, &docs, &self.freq);
        }
        Ok(())
    }
}
