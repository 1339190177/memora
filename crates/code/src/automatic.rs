//! A single SQLite owner dispatches bounded, immutable batches to inference
//! workers. Bulk work is recoverable from empty vector slots. Search requests
//! are durable flags on exact, project-owned body bindings.
mod cache;
pub use cache::{embedding_namespace, llama_namespace};
mod graph;
mod pagerank;

use crate::schedule::{self, BatchBudget, QueueDepths, Readiness};
use crate::{CodeIndex, IndexTimer, Priority, VectorProgress};
use anyhow::{Result, ensure};
use memora_model::{DIM, MODEL, Unit};
use rusqlite::{Connection, params};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet, VecDeque},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Brief,
    Module,
    Body,
}

impl Kind {
    fn counts(self, work: &mut schedule::IndexWork) -> &mut schedule::InputCounts {
        match self {
            Self::Brief => &mut work.brief,
            Self::Module => &mut work.module,
            Self::Body => &mut work.body,
        }
    }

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
    file: i64,
    low_value: bool,
}

impl Work {
    fn file_key(&self, hit: bool, ranks: &HashMap<i64, usize>) -> (schedule::TailBand, i64) {
        let rank = ranks.get(&self.file).copied().unwrap_or(usize::MAX);
        (schedule::tail_band(hit, self.low_value, rank), self.row)
    }
}

struct Item {
    work: Work,
    key: [u8; 32],
    text: String,
}

pub struct Batch(Vec<Item>);

impl Batch {
    #[cfg(feature = "partial-bench")]
    pub fn input_ids(&self) -> Vec<i64> {
        self.0.iter().map(|i| i.work.input).collect()
    }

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
    counts: schedule::IndexWork,
    db: &'a Connection,
    project: &'a str,
    namespace: Option<[u8; 32]>,
    bulk: VecDeque<Work>,
    live: VecDeque<Work>,
    requested: HashSet<i64>,
    progress: VectorProgress,
    /// Still sitting in `bulk` or `live`.
    queued: QueueDepths,
    /// Taken by a worker and not yet committed or returned by `retry`.
    inflight: QueueDepths,
    tail_sorted: bool,
    graph: Option<graph::Graph>,
    seen_queries: Vec<String>,
    file_paths: HashMap<i64, String>,
    file_rank: HashMap<i64, usize>,
}

impl CodeIndex<'_> {
    pub fn automatic_queue(&self, changed: &[String], recent: &[&str]) -> Result<AutoQueue<'_>> {
        let args = params![self.project, MODEL, (DIM * 4) as i64];
        let mut progress = VectorProgress::default();
        let changed = changed.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut work = Vec::new();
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
                // PageRank stays off this pass. The critical path is file order
                // through the first symbol of each file. Centrality is applied
                // later, and only to the brief tail.
                let file = if brief { r.get::<_, i64>(6)? } else { 0 };
                work.push(Work {
                    priority,
                    kind,
                    row: r.get(0)?,
                    reference: reference.unwrap_or_default(),
                    input: input.unwrap_or_default(),
                    copies: 1,
                    file,
                    low_value: brief && schedule::low_value_path(path),
                });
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
        // Stable: within a priority, SQL file order is the startup order.
        work.sort_by_key(|w| w.priority);
        // Identical representations within a worktree share one request too.
        let mut unique = HashMap::<i64, usize>::new();
        let mut bulk = VecDeque::<Work>::new();
        let mut queued = QueueDepths::default();
        let mut counts = schedule::IndexWork::default();
        counts.brief.reused_rows = progress.covered_symbols;
        counts.module.reused_rows = progress.module_vectors;
        counts.body.reused_rows = progress.chunk_vectors;
        for w in work {
            if let Some(&i) = unique.get(&w.input) {
                bulk[i].copies += 1;
            } else {
                if w.input != 0 {
                    unique.insert(w.input, bulk.len());
                }
                account(&mut queued, w.priority, 1);
                w.kind.counts(&mut counts).admit();
                bulk.push_back(w);
            }
        }
        let mut queue = AutoQueue {
            counts,
            db: self.db,
            project: self.project,
            namespace: self.namespace()?,
            progress,
            bulk,
            live: VecDeque::new(),
            requested: HashSet::new(),
            queued,
            inflight: QueueDepths::default(),
            tail_sorted: false,
            graph: None,
            seen_queries: Vec::new(),
            file_paths: HashMap::new(),
            file_rank: HashMap::new(),
        };
        queue.poll_requests()?;
        Ok(queue)
    }
}

fn account(depths: &mut QueueDepths, priority: Priority, delta: isize) {
    let slot = match priority {
        Priority::Demand => &mut depths.demand,
        Priority::Changed => &mut depths.changed,
        Priority::Recent => &mut depths.recent,
        Priority::Overview => &mut depths.overview,
        Priority::Modules => &mut depths.modules,
        Priority::Brief | Priority::Remaining => &mut depths.brief,
    };
    if delta >= 0 {
        *slot = slot.saturating_add(delta as usize);
    } else {
        *slot = slot.saturating_sub(delta.unsigned_abs());
    }
}

impl AutoQueue<'_> {
    /// Benchmark-only replay of a frozen fill order or a query's missing inputs.
    /// Keep all unselected work at the back in its previous order.
    #[cfg(feature = "partial-bench")]
    pub fn replay_first(&mut self, ids: &[i64]) -> Result<()> {
        let positions: HashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        self.bulk
            .make_contiguous()
            .sort_by_key(|w| positions.get(&w.input).copied().unwrap_or(usize::MAX));
        ensure!(
            self.bulk
                .iter()
                .take(ids.len())
                .map(|w| w.input)
                .eq(ids.iter().copied()),
            "missing or duplicate replay input"
        );
        Ok(())
    }

    pub fn next_kind(&self) -> Option<&'static str> {
        self.live
            .front()
            .or_else(|| self.bulk.front())
            .map(|w| w.kind.label())
    }

    pub fn priority(&self) -> Option<Priority> {
        self.live
            .front()
            .or_else(|| self.bulk.front())
            .map(|w| w.priority)
    }

    /// Summary work that still blocks a coverage stage. Demand is excluded.
    pub fn blocking_priority(&self) -> Option<Priority> {
        self.bulk.front().map(|w| w.priority)
    }

    pub fn work(&self) -> schedule::IndexWork {
        self.counts
    }

    pub fn progress(&self) -> VectorProgress {
        self.progress
    }

    /// Queued plus in-flight work. A stage advances only after `commit`.
    pub fn depths(&self) -> QueueDepths {
        self.queued.saturating_add(self.inflight)
    }

    pub fn queued(&self) -> QueueDepths {
        self.queued
    }

    pub fn stage(&self) -> Readiness {
        // On-demand body vectors are not summary coverage.
        let semantic = self.progress.covered_symbols
            + self.progress.symbol_vectors
            + self.progress.module_vectors
            > 0;
        schedule::stage(true, semantic, &self.depths())
    }

    pub fn backlog(&self) -> usize {
        self.bulk.len()
    }

    /// Reorder only the brief tail. File coverage stays off the graph path.
    /// Pin the policy and static signals on first use, then update only hints.
    pub fn order_background_tail(&mut self, query_paths: &[String]) -> Result<()> {
        if self.queued.brief == 0 {
            return Ok(());
        }
        if self.tail_sorted && self.seen_queries == query_paths {
            return Ok(());
        }
        self.order_tail(query_paths, graph::Policy::configured())
    }

    fn order_tail(&mut self, query_paths: &[String], policy: Option<graph::Policy>) -> Result<()> {
        if self.file_rank.is_empty() {
            self.file_rank = pagerank::rank(self.db, self.project)?;
            let mut stmt = self
                .db
                .prepare("SELECT id, path FROM code_file WHERE project=?")?;
            let mut rows = stmt.query([self.project])?;
            while let Some(row) = rows.next()? {
                self.file_paths.insert(row.get(0)?, row.get(1)?);
            }
        }
        if !self.tail_sorted
            && let Some(policy) = policy
        {
            self.graph = Some(graph::Graph::load(
                self.db,
                self.project,
                &self.bulk,
                policy,
            )?);
        }
        self.seen_queries = query_paths.to_vec();
        self.tail_sorted = true;
        let query = self
            .seen_queries
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        if let Some(graph) = &self.graph {
            let hits = self
                .file_paths
                .iter()
                .filter_map(|(&id, path)| query.contains(path.as_str()).then_some(id))
                .collect();
            graph.sort(self.bulk.make_contiguous(), &hits, &self.file_rank);
            return Ok(());
        }
        let mut items = self.bulk.drain(..).collect::<Vec<_>>();
        let paths = &self.file_paths;
        let ranks = &self.file_rank;
        items.sort_by(|a, b| {
            a.priority.cmp(&b.priority).then_with(|| {
                if a.priority != Priority::Brief {
                    // Stable for modules and any other band still in the queue.
                    return Ordering::Equal;
                }
                let band = |w: &Work| {
                    let path = paths.get(&w.file).map(String::as_str).unwrap_or("");
                    w.file_key(query.contains(path), ranks)
                };
                band(a).cmp(&band(b))
            })
        });
        self.bulk = items.into();
        Ok(())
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
                self.counts.body.admit();
                account(&mut self.queued, Priority::Demand, 1);
                self.live.push_back(Work {
                    priority: Priority::Demand,
                    kind: Kind::Body,
                    row: r.get(0)?,
                    reference: r.get(1)?,
                    input,
                    copies: 1,
                    file: 0,
                    low_value: false,
                });
            }
        }
        self.progress.pending_chunks = self.requested.len();
        Ok(())
    }

    /// The helper only accepts short, non-interactive work. Each worker
    /// receives one group at a time and never holds a SQLite cursor.
    pub fn take(&mut self, helper: bool, limit: usize, bytes: usize) -> Result<Option<Batch>> {
        self.take_limited(helper, BatchBudget::legacy(limit, bytes))
    }

    /// Stop before dispatch once the next text would exceed the token budget.
    /// The first text is always eligible so one long summary cannot stall.
    pub fn take_limited(&mut self, helper: bool, limit: BatchBudget) -> Result<Option<Batch>> {
        let mut timer = IndexTimer::start();
        let Some(ns) = self.namespace else {
            return Ok(None);
        };
        let mut items = Vec::new();
        let mut discarded = Vec::new();
        let mut size = 0;
        let mut token_size = 0;
        let priority = {
            let pending = if self.live.is_empty() {
                &mut self.bulk
            } else {
                &mut self.live
            };
            let Some(first) = pending.front() else {
                return Ok(None);
            };
            let priority = first.priority;
            let kind = first.kind;
            if helper && matches!(priority, Priority::Demand | Priority::Changed) {
                return Ok(None);
            }
            while let Some(w) = pending.front() {
                if w.priority != priority
                    || w.kind != kind
                    || items.len() >= limit.items.clamp(1, 32)
                {
                    break;
                }
                let text = w.kind.input(self.db, self.project, w.row)?;
                // The first-item exception keeps a long summary from stalling
                // the token budget. It must not admit a text the endpoint will
                // reject, or that item stays at the front of the queue.
                if !schedule::fits_embedding_context(1, text.len()) {
                    discarded.push(pending.pop_front().unwrap());
                    continue;
                }
                let cost = tokens(&text);
                let bytes = size + text.len();
                let over_budget = bytes > limit.bytes
                    || token_size + cost > limit.tokens
                    || !schedule::fits_embedding_context(items.len() + 1, bytes);
                if (over_budget && !items.is_empty()) || (helper && text.len() > 1024) {
                    break;
                }
                size += text.len();
                token_size += cost;
                let work = pending.pop_front().unwrap();
                items.push(Item {
                    key: work.kind.key(&ns, &text),
                    text,
                    work,
                });
            }
            priority
        };
        for work in discarded {
            self.discard_unembeddable(work)?;
        }
        if !items.is_empty() {
            let n = -(items.len() as isize);
            account(&mut self.queued, priority, n);
            account(&mut self.inflight, priority, items.len() as isize);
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

    fn discard_unembeddable(&mut self, work: Work) -> Result<()> {
        let counts = work.kind.counts(&mut self.counts);
        counts.remaining -= 1;
        counts.discarded += 1;
        account(&mut self.queued, work.priority, -1);
        if work.kind == Kind::Body {
            self.db.execute(
                "UPDATE code_ref SET wanted=0 WHERE input=? AND wanted=1",
                [work.input],
            )?;
            self.requested.remove(&work.input);
            self.progress.pending_chunks = self.requested.len();
        }
        Ok(())
    }

    pub fn retry(&mut self, batch: Batch) {
        for item in batch.0.into_iter().rev() {
            item.work.kind.counts(&mut self.counts).retries += 1;
            account(&mut self.inflight, item.work.priority, -1);
            account(&mut self.queued, item.work.priority, 1);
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
        self.commit_if(batch, vectors, || true)
    }

    /// The owning workbench can revoke a job while it waits for SQLite.
    /// Keep this check nonblocking as it runs inside the write transaction.
    pub fn commit_if(
        &mut self,
        batch: Batch,
        vectors: Vec<Unit>,
        active: impl FnOnce() -> bool,
    ) -> Result<()> {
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
        ensure!(active(), "indexing job revoked");
        tx.commit()?;
        timer.lap("batch.commit", batch.0.len());
        self.counts.brief.committed_rows +=
            progress.covered_symbols - self.progress.covered_symbols;
        self.counts.module.committed_rows += progress.module_vectors - self.progress.module_vectors;
        self.counts.body.committed_rows += progress.chunk_vectors - self.progress.chunk_vectors;
        for item in batch.0 {
            item.work.kind.counts(&mut self.counts).remaining -= 1;
            account(&mut self.inflight, item.work.priority, -1);
            self.requested.remove(&item.work.input);
        }
        progress.pending_chunks = self.requested.len();
        self.progress = progress;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TrackedTree;
    use std::{fs, process::Command};

    fn project(files: &[(&str, &str)]) -> Result<(tempfile::TempDir, Connection)> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        for (path, body) in files {
            let full = root.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(full, body)?;
        }
        git(&["add", "."]);
        let db = Connection::open(root.join("index.sqlite"))?;
        let project = root.to_str().unwrap();
        let index = CodeIndex::new(&db, project);
        let tree = TrackedTree::read(project)?;
        index.refresh_tree(&tree, |_, _| Ok(()))?;
        index.bind_worktree(&tree, &[9; 32], || Ok(()))?;
        Ok((tmp, db))
    }

    fn fake(texts: &[&str]) -> Result<Vec<Unit>> {
        texts
            .iter()
            .map(|text| {
                let mut values = vec![0.; DIM];
                values[text.len() % DIM] = 1.;
                Unit::new(values)
            })
            .collect()
    }

    fn drain_until(
        queue: &mut AutoQueue<'_>,
        done: impl Fn(Option<Priority>) -> bool,
    ) -> Result<()> {
        while !done(queue.blocking_priority()) {
            let Some(batch) = queue.take(false, 32, 8_192)? else {
                break;
            };
            let vectors = fake(&batch.texts())?;
            queue.commit(batch, vectors)?;
        }
        Ok(())
    }

    #[test]
    fn coverage_stages_advance_and_demand_does_not_reopen_them() -> Result<()> {
        let body = (0..6)
            .map(|i| format!("fn item_{i}() {{}}\n"))
            .collect::<String>();
        let (tmp, db) = project(&[("lib.rs", &body), ("other.rs", "fn other() {}\n")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        assert_eq!(queue.stage(), Readiness::LexicalReady);
        assert!(queue.depths().overview >= 2);
        assert!(queue.depths().brief >= 5);
        assert_eq!(queue.depths().demand, 0);
        let first = queue
            .take_limited(
                false,
                BatchBudget {
                    items: 1,
                    bytes: 8_192,
                    tokens: usize::MAX,
                },
            )?
            .unwrap();
        assert_eq!(first.texts().len(), 1);
        let vectors = fake(&first.texts())?;
        queue.commit(first, vectors)?;
        assert_eq!(queue.stage(), Readiness::HybridPartial);
        drain_until(
            &mut queue,
            |p| !matches!(p, Some(priority) if priority <= Priority::Overview),
        )?;
        assert!(queue.stage() >= Readiness::FileCoverageReady);
        assert_eq!(queue.depths().file_open(), 0);
        drain_until(&mut queue, |p| !matches!(p, Some(Priority::Modules)))?;
        if queue.depths().brief > 0 {
            assert_eq!(queue.stage(), Readiness::ModuleCoverageReady);
        }
        drain_until(&mut queue, |priority| priority.is_none())?;
        assert_eq!(queue.stage(), Readiness::SummaryIndexComplete);
        assert!(queue.blocking_priority().is_none());
        db.execute("UPDATE code_ref SET wanted=1 WHERE chunk IS NOT NULL", [])?;
        queue.poll_requests()?;
        assert_eq!(queue.priority(), Some(Priority::Demand));
        assert_eq!(queue.stage(), Readiness::SummaryIndexComplete);
        assert!(queue.depths().demand > 0);
        assert!(queue.blocking_priority().is_none());
        Ok(())
    }

    #[test]
    fn batch_leaves_room_for_each_module_boundary() -> Result<()> {
        let (tmp, db) = project(&[("a.rs", "fn a() {}"), ("b.rs", "fn b() {}")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        drain_until(&mut queue, |p| p == Some(Priority::Modules))?;
        // Two texts of 4096 bytes fit the raw byte budget but require
        // 8196 tokens under the conservative check at the endpoint.
        db.execute(
            "UPDATE code_module SET summary=substr(?, 1, 4096-length(path)-?)",
            params!["module ".repeat(600), "\nResponsibilities: ".len() as i64],
        )?;
        for _ in 0..2 {
            let batch = queue.take(false, 32, 8192)?.unwrap();
            assert_eq!(batch.kind(), "module");
            assert_eq!(batch.texts().len(), 1);
            assert_eq!(batch.bytes(), 4096);
        }
        Ok(())
    }

    #[test]
    fn oversize_first_item_is_dropped_instead_of_stalling_the_queue() -> Result<()> {
        let (tmp, db) = project(&[("a.rs", "fn a() {}"), ("b.rs", "fn b() {}")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        drain_until(&mut queue, |p| p == Some(Priority::Modules))?;
        db.execute(
            "UPDATE code_module SET summary=? WHERE id=(SELECT min(id) FROM code_module)",
            params!["x".repeat(8_191)],
        )?;
        let batch = queue.take(false, 32, 8_192)?.unwrap();
        assert_eq!(batch.kind(), "module");
        assert!(batch.texts().iter().all(|text| text.len() < 8_191));
        assert_eq!(queue.work().module.discarded, 1);
        assert_eq!(queue.work().module.remaining, queue.depths().modules);
        Ok(())
    }

    #[test]
    fn token_budget_stops_before_the_byte_cap() -> Result<()> {
        let body = (0..24)
            .map(|i| format!("fn short_name_{i}() {{}}\n"))
            .collect::<String>();
        let (tmp, db) = project(&[("lib.rs", &body)])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut limited = index.automatic_queue(&[], &[])?;
        let mut open = index.automatic_queue(&[], &[])?;
        let skip = |queue: &mut AutoQueue<'_>| -> Result<()> {
            while matches!(queue.priority(), Some(priority) if priority < Priority::Brief) {
                if queue.take(false, 32, 8_192)?.is_none() {
                    break;
                }
            }
            Ok(())
        };
        skip(&mut limited)?;
        skip(&mut open)?;
        assert_eq!(limited.priority(), Some(Priority::Brief));
        let tight = limited
            .take_limited(
                false,
                BatchBudget {
                    items: 32,
                    bytes: 8_192,
                    tokens: 1,
                },
            )?
            .unwrap();
        let wide = open.take(false, 32, 8_192)?.unwrap();
        assert_eq!(tight.texts().len(), 1);
        assert!(wide.texts().len() > tight.texts().len());
        assert!(limited.queued().brief > open.queued().brief);
        Ok(())
    }

    #[test]
    fn graph_and_hybrid_keep_modules_and_finish_despite_repeated_query_hints() -> Result<()> {
        for policy in [graph::Policy::Graph, graph::Policy::Hybrid] {
            exercise_tail(policy)?;
        }
        Ok(())
    }

    fn exercise_tail(policy: graph::Policy) -> Result<()> {
        let big = (0..20)
            .map(|i| format!("fn large_{i}() {{}}\n"))
            .collect::<String>();
        let (tmp, db) = project(&[
            ("large.rs", &big),
            (
                "small.rs",
                "fn start() {}\nfn small_one() {}\npub fn public_api() {}\n",
            ),
        ])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        drain_until(&mut queue, |p| p == Some(Priority::Modules))?;
        let ids = |q: &AutoQueue<'_>| {
            q.bulk
                .iter()
                .filter(|w| w.priority == Priority::Modules)
                .map(|w| w.input)
                .collect::<Vec<_>>()
        };
        let modules = ids(&queue);
        assert!(!modules.is_empty());
        let before = queue.depths();
        let hot = ["large.rs".to_owned()];
        queue.order_tail(&hot, Some(policy))?;
        assert_eq!(queue.depths(), before);
        assert_eq!(ids(&queue), modules);
        drain_until(&mut queue, |p| p == Some(Priority::Brief))?;
        let order = |q: &AutoQueue<'_>| q.bulk.iter().map(|w| w.row).collect::<Vec<_>>();
        let initial = order(&queue);
        queue.order_background_tail(&["small.rs".into()])?;
        assert_ne!(initial, order(&queue));
        queue.order_background_tail(&hot)?;
        assert_eq!(initial, order(&queue));

        let mut names = Vec::new();
        let mut retried = false;
        while let Some(batch) = queue.take(false, 1, 8192)? {
            assert_eq!(batch.0[0].work.row, initial[names.len()]);
            if !retried && names.len() == initial.len().div_ceil(2) {
                queue.retry(batch);
                queue.order_background_tail(&hot)?;
                retried = true;
                continue;
            }
            names.push(batch.texts()[0].to_owned());
            let vectors = fake(&batch.texts())?;
            queue.commit(batch, vectors)?;
            let mut hints = hot.to_vec();
            hints.push(format!("other-{}.rs", names.len()));
            queue.order_background_tail(&hints)?;
        }
        assert_eq!(names.len(), initial.len());
        // Four bonus rounds plus the ordinary first round, then small.rs.
        assert!(names[5].contains("public_api"), "{names:?}");
        assert!(names[7].contains("small_one"));
        assert_eq!(queue.stage(), Readiness::SummaryIndexComplete);
        Ok(())
    }

    #[test]
    fn background_tail_orders_query_hits_ahead_of_generated_files() -> Result<()> {
        let pair = |name: &str| format!("fn {name}_first() {{}}\nfn {name}_second() {{}}\n");
        let (tmp, db) = project(&[
            ("hot.rs", &pair("hot")),
            ("plain.rs", &pair("plain")),
            ("generated/gen.rs", &pair("gen")),
        ])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        drain_until(&mut queue, |p| matches!(p, Some(Priority::Brief) | None))?;
        assert!(queue.depths().brief >= 3);
        queue.order_background_tail(&["hot.rs".into()])?;
        queue.order_background_tail(&["hot.rs".into()])?;
        let mut texts = Vec::new();
        while queue.blocking_priority() == Some(Priority::Brief) {
            let batch = queue.take(false, 1, 8_192)?.unwrap();
            texts.push(batch.texts()[0].to_owned());
        }
        let hot = texts.iter().position(|t| t.contains("hot_second")).unwrap();
        let plain = texts
            .iter()
            .position(|t| t.contains("plain_second"))
            .unwrap();
        let generated = texts.iter().position(|t| t.contains("gen_second")).unwrap();
        assert!(hot < plain);
        assert!(plain < generated);
        Ok(())
    }

    #[test]
    fn shared_summary_input_is_charged_once_and_covers_both_rows() -> Result<()> {
        let (tmp, db) = project(&[("a.rs", "fn a() {}"), ("b.rs", "fn b() {}")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        db.execute(
            "UPDATE code_ref SET input=(SELECT input FROM code_ref WHERE symbol IS NOT NULL ORDER BY symbol LIMIT 1)
             WHERE symbol IS NOT NULL", [],
        )?;
        let mut queue = index.automatic_queue(&[], &[])?;
        assert_eq!(queue.work().brief.unique, 1);
        let batch = queue.take(false, 32, 8192)?.unwrap();
        assert_eq!(batch.copies(), 2);
        let vectors = fake(&batch.texts())?;
        queue.commit(batch, vectors)?;
        assert_eq!(queue.work().brief.committed_rows, 2);
        assert_eq!(queue.work().brief.remaining, 0);
        Ok(())
    }

    #[test]
    fn demand_body_commit_does_not_advance_hybrid_partial() -> Result<()> {
        let (tmp, db) = project(&[("a.rs", "fn a() { let value = 1; }\n")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        assert_eq!(queue.stage(), Readiness::LexicalReady);
        db.execute("UPDATE code_ref SET wanted=1 WHERE chunk IS NOT NULL", [])?;
        queue.poll_requests()?;
        assert_eq!(queue.priority(), Some(Priority::Demand));
        let batch = queue.take(false, 32, 8_192)?.unwrap();
        let vectors = fake(&batch.texts())?;
        queue.commit(batch, vectors)?;
        assert!(queue.progress().chunk_vectors > 0);
        assert_eq!(
            queue.work().body.committed_rows,
            queue.progress().chunk_vectors
        );
        assert_eq!(queue.work().body.remaining, 0);
        assert_eq!(queue.work().brief.committed_rows, 0);
        assert_eq!(queue.progress().symbol_vectors, 0);
        assert_eq!(queue.stage(), Readiness::LexicalReady);
        Ok(())
    }

    #[test]
    fn last_overview_stays_below_file_coverage_until_commit() -> Result<()> {
        let (tmp, db) = project(&[("a.rs", "fn a() {}\n"), ("b.rs", "fn b() {}\n")])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut queue = index.automatic_queue(&[], &[])?;
        let one = BatchBudget {
            items: 1,
            bytes: 8_192,
            tokens: usize::MAX,
        };
        while queue.depths().file_open() > 1 {
            let batch = queue.take_limited(false, one)?.unwrap();
            assert!(matches!(
                batch.priority(),
                Priority::Changed | Priority::Recent | Priority::Overview
            ));
            let vectors = fake(&batch.texts())?;
            queue.commit(batch, vectors)?;
        }
        assert_eq!(queue.depths().file_open(), 1);
        let before = queue.stage();
        assert!(before < Readiness::FileCoverageReady);
        let last = queue.take_limited(false, one)?.unwrap();
        let held = queue.stage();
        assert!(held < Readiness::FileCoverageReady);
        assert!(held >= before);
        let before_retry = queue.work().brief;
        queue.retry(last);
        let after = queue.work().brief;
        assert_eq!(after.remaining, before_retry.remaining);
        assert_eq!(after.unique, before_retry.unique);
        assert_eq!(after.retries, 1);
        assert_eq!(queue.stage(), before);
        assert_eq!(queue.depths().file_open(), 1);
        let last = queue.take_limited(false, one)?.unwrap();
        let vectors = fake(&last.texts())?;
        queue.commit(last, vectors)?;
        assert_eq!(queue.depths().file_open(), 0);
        assert_eq!(queue.work().brief.remaining + 1, after.remaining);
        assert_eq!(queue.work().brief.committed_rows, 2);
        assert_eq!(index.automatic_queue(&[], &[])?.work().brief.reused_rows, 2);
        assert!(queue.stage() >= Readiness::FileCoverageReady);
        Ok(())
    }

    #[test]
    fn tail_reorder_keeps_module_scan_order() -> Result<()> {
        let (tmp, db) = project(&[
            ("a.rs", "fn a_first() {}\nfn a_second() {}\n"),
            ("b.rs", "fn b_first() {}\nfn b_second() {}\n"),
        ])?;
        let root = tmp.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut baseline = index.automatic_queue(&[], &[])?;
        let mut ordered = index.automatic_queue(&[], &[])?;
        let skip = |queue: &mut AutoQueue<'_>| -> Result<()> {
            while matches!(queue.blocking_priority(), Some(priority) if priority < Priority::Modules)
            {
                if queue.take(false, 32, 8_192)?.is_none() {
                    break;
                }
            }
            Ok(())
        };
        skip(&mut baseline)?;
        skip(&mut ordered)?;
        ordered.order_background_tail(&["b.rs".into()])?;
        let modules = |queue: &mut AutoQueue<'_>| -> Result<Vec<String>> {
            let mut texts = Vec::new();
            while queue.blocking_priority() == Some(Priority::Modules) {
                let batch = queue.take(false, 1, 8_192)?.unwrap();
                texts.push(batch.texts()[0].to_owned());
            }
            Ok(texts)
        };
        let before = modules(&mut baseline)?;
        let after = modules(&mut ordered)?;
        assert_eq!(before, after);
        assert!(!before.is_empty());
        Ok(())
    }
}
