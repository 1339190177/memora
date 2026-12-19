//! A single SQLite owner dispatches bounded, immutable batches to inference
//! workers. Bulk work is recoverable from empty vector slots. Search requests
//! are durable flags on exact, project-owned body bindings.
mod cache;
mod pagerank;

use crate::{CodeIndex, IndexTimer, Priority, VectorProgress};
use anyhow::{Result, ensure};
use memora_model::{DIM, MODEL, Unit};
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Brief,
    Module,
    Body,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Brief => "brief",
            Self::Module => "module",
            Self::Body => "body",
        }
    }
}

struct Work {
    priority: Priority,
    kind: Kind,
    row: i64,
    reference: i64,
    input: i64,
    copies: usize,
}

struct Item {
    work: Work,
    key: [u8; 32],
    text: String,
}

pub struct Batch(Vec<Item>);

impl Batch {
    pub fn texts(&self) -> Vec<&str> {
        self.0.iter().map(|i| i.text.as_str()).collect()
    }
    pub fn priority(&self) -> Priority {
        self.0[0].work.priority
    }
    pub fn kind(&self) -> &'static str {
        self.0[0].work.kind.label()
    }
    pub fn bytes(&self) -> usize {
        self.0.iter().map(|i| i.text.len()).sum()
    }
    pub fn tokens(&self) -> usize {
        self.0.iter().map(|i| tokens(&i.text)).sum()
    }
    pub fn copies(&self) -> usize {
        self.0.iter().map(|i| i.work.copies).sum()
    }
}

fn tokens(text: &str) -> usize {
    let mut n = 0;
    let mut in_word = false;
    for c in text.chars() {
        if ('\u{3400}'..='\u{9fff}').contains(&c) {
            n += 1;
            in_word = false;
        } else if c.is_alphanumeric() || c == '_' {
            if !in_word {
                n += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    n
}

pub struct AutoQueue<'a> {
    db: &'a Connection,
    project: &'a str,
    namespace: Option<[u8; 32]>,
    bulk: VecDeque<Work>,
    live: VecDeque<Work>,
    requested: HashSet<i64>,
    progress: VectorProgress,
}

impl CodeIndex<'_> {
    pub fn automatic_queue(&self, changed: &[String], recent: &[&str]) -> Result<AutoQueue<'_>> {
        let args = params![self.project, MODEL, (DIM * 4) as i64];
        let mut progress = VectorProgress::default();
        let changed = changed.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut work = Vec::new();
        let mut round = 0usize;
        let mut last = None;
        for (kind, query) in [
            (
                Kind::Brief,
                "SELECT s.id,f.path,r.id,r.input,length(v.vector)=?3,
              NOT EXISTS (SELECT 1 FROM code_chunk c WHERE c.symbol=s.id
                AND (c.model IS NOT ?2 OR length(c.vector) IS NOT ?3))
              ,s.file FROM code_file f JOIN code_symbol s ON s.file=f.id
              LEFT JOIN code_ref r ON r.symbol=s.id LEFT JOIN code_vector v ON v.id=r.input
              WHERE f.project=?1 ORDER BY f.id,s.id",
            ),
            (
                Kind::Module,
                "SELECT m.id,m.path,r.id,r.input,length(v.vector)=?3,
              m.model IS ?2 AND length(m.vector)=?3
              FROM code_module m LEFT JOIN code_ref r ON r.module=m.id
              LEFT JOIN code_vector v ON v.id=r.input WHERE m.project=?1 ORDER BY m.id",
            ),
        ] {
            let mut stmt = self.db.prepare(query)?;
            let mut rows = stmt.query(args)?;
            while let Some(r) = rows.next()? {
                let brief = kind == Kind::Brief;
                progress.modules += usize::from(!brief);
                let path = r.get_ref(1)?.as_str()?;
                let first = last.as_deref() != Some(path);
                if first {
                    last = Some(path.to_owned());
                    round = 0;
                }
                let ready = r.get::<_, Option<bool>>(4)? == Some(true);
                let full = r.get::<_, Option<bool>>(5)? == Some(true);
                if ready || full {
                    progress.symbol_vectors += usize::from(brief && ready);
                    progress.covered_symbols += usize::from(brief);
                    progress.module_vectors += usize::from(!brief);
                    continue;
                }
                let reference = r.get::<_, Option<i64>>(2)?;
                let input = r.get::<_, Option<i64>>(3)?;
                if reference.is_some() && input.is_none() {
                    progress.skipped += 1;
                    continue;
                }
                let priority = if changed.contains(path) {
                    Priority::Changed
                } else if !brief {
                    Priority::Modules
                } else if recent.contains(&path) {
                    Priority::Recent
                } else if first {
                    Priority::Overview
                } else {
                    Priority::Brief
                };
                // Before a model is started these rows are for reporting only.
                let file = if brief { r.get::<_, i64>(6)? } else { 0 };
                work.push((
                    file,
                    round,
                    Work {
                        priority,
                        kind,
                        row: r.get(0)?,
                        reference: reference.unwrap_or_default(),
                        input: input.unwrap_or_default(),
                        copies: 1,
                    },
                ));
                round += 1;
            }
        }
        (progress.chunks, progress.chunk_vectors) = self.db.query_row(
            "SELECT count(*), count(*) FILTER (WHERE (c.model IS ?2 AND length(c.vector)=?3)
                OR length(v.vector)=?3)
             FROM code_file f JOIN code_symbol s ON s.file=f.id JOIN code_chunk c ON c.symbol=s.id
             LEFT JOIN code_ref r ON r.chunk=c.id LEFT JOIN code_vector v ON v.id=r.input
             WHERE f.project=?1",
            args,
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
        )?;
        if work.len() > 1 {
            let ranks = pagerank::rank(self.db, self.project)?;
            work.sort_by_key(|(file, round, w)| match w.priority {
                Priority::Overview | Priority::Brief => (
                    w.priority,
                    *round,
                    ranks.get(file).copied().unwrap_or(usize::MAX),
                ),
                _ => (w.priority, 0, 0),
            });
        }
        // Identical representations within a worktree share one request too.
        let mut unique = HashMap::<i64, usize>::new();
        let mut bulk = VecDeque::<Work>::new();
        for (_, _, w) in work {
            if let Some(&i) = unique.get(&w.input) {
                bulk[i].copies += 1;
            } else {
                if w.input != 0 {
                    unique.insert(w.input, bulk.len());
                }
                bulk.push_back(w);
            }
        }
        let mut queue = AutoQueue {
            db: self.db,
            project: self.project,
            namespace: self.namespace()?,
            progress,
            bulk,
            live: VecDeque::new(),
            requested: HashSet::new(),
        };
        queue.poll_requests()?;
        Ok(queue)
    }
}

impl AutoQueue<'_> {
    pub fn priority(&self) -> Option<Priority> {
        self.live
            .front()
            .or_else(|| self.bulk.front())
            .map(|w| w.priority)
    }
    pub fn progress(&self) -> VectorProgress {
        self.progress
    }
    pub fn backlog(&self) -> usize {
        self.bulk.len()
    }

    pub fn poll_requests(&mut self) -> Result<()> {
        // A large stream of queries cannot fill memory or displace an edit
        // indefinitely. More requests remain durable until the next poll.
        let mut query = self.db.prepare_cached(
            "SELECT r.chunk,r.id,r.input FROM code_ref r JOIN code_vector v ON v.id=r.input
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.wanted=1 AND length(v.vector) IS NOT ?2 ORDER BY r.id LIMIT 256",
        )?;
        let mut rows = query.query(params![self.project, (DIM * 4) as i64])?;
        while let Some(r) = rows.next()? {
            let input = r.get(2)?;
            if self.requested.insert(input) {
                self.live.push_back(Work {
                    priority: Priority::Demand,
                    kind: Kind::Body,
                    row: r.get(0)?,
                    reference: r.get(1)?,
                    input,
                    copies: 1,
                });
            }
        }
        self.progress.pending_chunks = self.requested.len();
        Ok(())
    }

    /// The helper only accepts short, non-interactive work. Each worker
    /// receives one group at a time and never holds a SQLite cursor.
    pub fn take(&mut self, helper: bool, limit: usize, bytes: usize) -> Result<Option<Batch>> {
        let mut timer = IndexTimer::start();
        let Some(ns) = self.namespace else {
            return Ok(None);
        };
        let pending = if self.live.is_empty() {
            &mut self.bulk
        } else {
            &mut self.live
        };
        let Some(first) = pending.front() else {
            return Ok(None);
        };
        let priority = first.priority;
        if helper && matches!(priority, Priority::Demand | Priority::Changed) {
            return Ok(None);
        }
        let limit = limit.clamp(1, 32);
        let mut items = Vec::new();
        let mut size = 0;
        // Interactive edits keep arrival order. Other priorities pack a short
        // window so one long summary cannot stall later short inputs.
        let pack = !matches!(priority, Priority::Demand | Priority::Changed);
        if pack {
            let mut window = Vec::new();
            while window.len() < 64 {
                match pending.front() {
                    Some(w) if w.priority == priority => window.push(pending.pop_front().unwrap()),
                    _ => break,
                }
            }
            let mut deferred = VecDeque::new();
            for w in window {
                if items.len() >= limit {
                    deferred.push_back(w);
                    continue;
                }
                let text = w.kind.input(self.db, self.project, w.row)?;
                if helper && text.len() > 1024 {
                    deferred.push_back(w);
                    continue;
                }
                if size + text.len() > bytes && !items.is_empty() {
                    deferred.push_back(w);
                    continue;
                }
                size += text.len();
                items.push(Item {
                    key: w.kind.key(&ns, &text),
                    text,
                    work: w,
                });
            }
            for w in deferred.into_iter().rev() {
                pending.push_front(w);
            }
        } else {
            while let Some(w) = pending.front() {
                if w.priority != priority || items.len() >= limit {
                    break;
                }
                let text = w.kind.input(self.db, self.project, w.row)?;
                if (size + text.len() > bytes && !items.is_empty()) || (helper && text.len() > 1024)
                {
                    break;
                }
                size += text.len();
                items.push(Item {
                    key: w.kind.key(&ns, &text),
                    text,
                    work: pending.pop_front().unwrap(),
                });
            }
        }
        if let Some(batch) = (!items.is_empty()).then_some(Batch(items)) {
            timer.record(
                "batch.prepare",
                batch.kind(),
                batch.texts().len(),
                batch.bytes(),
            );
            timer.record("batch.tokens", batch.kind(), batch.tokens(), batch.copies());
            Ok(Some(batch))
        } else {
            timer.lap("batch.prepare", 0);
            Ok(None)
        }
    }

    pub fn retry(&mut self, batch: Batch) {
        for item in batch.0.into_iter().rev() {
            let queue = if item.work.kind == Kind::Body {
                &mut self.live
            } else {
                &mut self.bulk
            };
            queue.push_front(item.work);
        }
    }

    /// A stale response invalidates the whole transaction, including a
    /// batch for a file whose SQLite row numbers were recycled mid-flight.
    pub fn commit(&mut self, batch: Batch, vectors: Vec<Unit>) -> Result<()> {
        let mut timer = IndexTimer::start();
        ensure!(batch.0.len() == vectors.len(), "missing code vectors");
        let tx = self.db.unchecked_transaction()?;
        let mut progress = self.progress;
        for (item, vector) in batch.0.iter().zip(vectors) {
            let w = &item.work;
            let n = tx
                .prepare_cached(
                    "UPDATE code_vector SET vector=?1 WHERE id=?2 AND key=?3 AND EXISTS
                (SELECT 1 FROM code_ref r JOIN code_scope p ON p.id=r.scope
                 WHERE r.id=?4 AND r.input=?2 AND p.project=?5 AND p.namespace=?6)",
                )?
                .execute(params![
                    vector.bytes(),
                    w.input,
                    item.key,
                    w.reference,
                    self.project,
                    self.namespace
                ])?;
            ensure!(n == 1, "code index changed during inference");
            match w.kind {
                Kind::Brief => {
                    progress.symbol_vectors += w.copies;
                    progress.covered_symbols += w.copies;
                }
                Kind::Module => progress.module_vectors += w.copies,
                Kind::Body => {
                    tx.prepare_cached("UPDATE code_ref SET wanted=0 WHERE input=? AND wanted=1")?
                        .execute([w.input])?;
                    progress.chunk_vectors += tx
                        .prepare_cached(
                            "SELECT count(*) FROM code_ref r JOIN code_scope p ON p.id=r.scope
                         WHERE r.input=? AND p.project=?",
                        )?
                        .query_row(params![w.input, self.project], |r| r.get::<_, i64>(0))?
                        as usize;
                }
            }
        }
        tx.commit()?;
        timer.lap("batch.commit", batch.0.len());
        for item in batch.0 {
            self.requested.remove(&item.work.input);
        }
        progress.pending_chunks = self.requested.len();
        self.progress = progress;
        Ok(())
    }
}
