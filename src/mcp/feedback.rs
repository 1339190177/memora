//! Connection-local outcomes with optional aggregate transition counts. Never retain task text or arguments.
use super::search::{Matches, SHORTLIST};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Feedback {
    history: Option<rusqlite::Connection>,
    previous_read: Option<String>,
    suggested: &'static [&'static str],
    transitions: HashMap<String, HashMap<String, u8>>,
    outcomes: HashMap<String, (u8, u8)>,
    last: Option<(blake3::Hash, String)>,
}

impl Feedback {
    pub fn open(path: &std::path::Path) -> rusqlite::Result<Self> {
        let db = rusqlite::Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS memora_read_edges (
            source TEXT NOT NULL, target TEXT NOT NULL,
            hits INTEGER NOT NULL CHECK(hits BETWEEN 1 AND 255),
            PRIMARY KEY(source,target)) WITHOUT ROWID",
        )?;
        Ok(Self {
            history: Some(db),
            ..Default::default()
        })
    }

    fn historical(&self, name: &str) -> u8 {
        if !self.suggested.contains(&name) {
            return 0;
        }
        let (Some(db), Some(source)) = (&self.history, &self.previous_read) else {
            return 0;
        };
        db.query_row(
            "SELECT hits FROM memora_read_edges WHERE source=?1 AND target=?2",
            [source.as_str(), name],
            |row| row.get(0),
        )
        .unwrap_or_default()
    }

    pub fn record(&mut self, name: &str, success: bool, suggested: &'static [&'static str]) {
        self.last = None;
        let read = success && super::search::rankable_read(name);
        if let Some(previous) = self.previous_read.take()
            && read
            && name != previous
            && self.suggested.contains(&name)
        {
            // Learn only known, successful continuations. The router bounds
            // the key set and repeated transitions saturate per connection.
            // Contention or a full disk must never turn a completed read into an error.
            if let Some(db) = &self.history {
                let _ = db.execute(
                    "INSERT INTO memora_read_edges VALUES (?1, ?2, 1)
                    ON CONFLICT(source,target) DO UPDATE SET hits=min(hits+1, 255)",
                    [previous.as_str(), name],
                );
            }
            let count = self
                .transitions
                .entry(previous)
                .or_default()
                .entry(name.into())
                .or_default();
            *count = count.saturating_add(1);
        }
        self.previous_read = read.then(|| name.to_owned());
        self.suggested = if read { suggested } else { &[] };
        let (wins, total) = self.outcomes.entry(name.into()).or_default();
        if *total >= 8 {
            *wins /= 2;
            *total /= 2;
        }
        *wins += u8::from(success);
        *total += 1;
    }

    pub fn rerank(&mut self, query: &str, matches: &mut Matches<'_>) {
        let last = self.last.take();
        // Keep multi-page results, exact lookups, and writes in their original order.
        if matches.page_size != SHORTLIST
            || !(2..=SHORTLIST).contains(&matches.names.len())
            || !matches
                .names
                .iter()
                .all(|n| super::search::rankable_read(n))
        {
            return;
        }
        let hash = blake3::hash(query.as_bytes());
        let skipped = last.filter(|(h, _)| *h == hash);
        matches.names.sort_by_cached_key(|&name| {
            let (wins, total) = self.outcomes.get(name).copied().unwrap_or_default();
            let rate = (u16::from(wins) + 1) * 100 / (u16::from(total) + 2);
            // Only break ties inside the existing read shortlist.
            let follows = self.suggested.contains(&name);
            let learned = self
                .previous_read
                .as_ref()
                .and_then(|prior| self.transitions.get(prior))
                .and_then(|edges| edges.get(name))
                .copied()
                .unwrap_or_default();
            let penalty = if skipped.as_ref().is_some_and(|(_, n)| n == name) {
                20
            } else {
                0
            };
            std::cmp::Reverse((
                rate.saturating_add(if follows { 40 } else { 0 })
                    .saturating_sub(penalty),
                follows,
                learned,
                self.historical(name),
                self.suggested.first() == Some(&name),
            ))
        });
        self.last = Some((hash, matches.names[0].into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_persists_only_supported_successful_reads() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history.sqlite");
        let next = super::super::guidance::read_successors("knowledge.query");
        {
            let mut f = Feedback::open(&file).unwrap();
            f.record("knowledge.query", true, next);
            f.record("knowledge.inspect", false, &[]);
            f.record("knowledge.query", true, next);
            f.record("memory.list", true, &[]);
            f.record("knowledge.query", true, next);
            f.record("knowledge.expand", true, &[]);
        }
        let mut f = Feedback::open(&file).unwrap();
        let count: i64 = f
            .history
            .as_ref()
            .unwrap()
            .query_row("SELECT count(*) FROM memora_read_edges", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(f.historical("knowledge.expand"), 0);
        f.record("knowledge.query", true, next);
        let mut m = Matches {
            names: vec!["knowledge.inspect", "knowledge.expand"],
            page_size: SHORTLIST,
        };
        f.rerank("domain", &mut m);
        assert_eq!(m.names[0], "knowledge.expand");
        assert!(Feedback::default().history.is_none());
    }

    #[test]
    fn completed_reads_break_ties_for_the_next_step() {
        let mut f = Feedback::default();
        f.record(
            "knowledge.query",
            true,
            super::super::guidance::read_successors("knowledge.query"),
        );
        let mut m = Matches {
            names: vec!["knowledge.expand", "knowledge.inspect"],
            page_size: SHORTLIST,
        };
        f.rerank("knowledge", &mut m);
        assert_eq!(m.names[0], "knowledge.inspect");
    }

    #[test]
    fn successful_read_paths_break_ties_and_empty_results_redirect() {
        let mut f = Feedback::default();
        let next = super::super::guidance::read_successors("knowledge.query");
        f.record("knowledge.inspect", true, &[]);
        f.record("knowledge.query", true, next);
        f.record("knowledge.expand", true, &[]);
        f.record("knowledge.query", true, next);
        let mut m = Matches {
            names: vec!["knowledge.inspect", "knowledge.expand"],
            page_size: SHORTLIST,
        };
        f.rerank("domain", &mut m);
        assert_eq!(m.names[0], "knowledge.expand");
        f.record("knowledge.query", true, &["knowledge.recall"]);
        let mut m = Matches {
            names: vec!["knowledge.query", "knowledge.recall"],
            page_size: SHORTLIST,
        };
        f.rerank("domain", &mut m);
        assert_eq!(m.names[0], "knowledge.recall");
    }

    #[test]
    fn skips_and_outcomes_only_reorder_ambiguous_reads() {
        let mut f = Feedback::default();
        let rank = |f: &mut Feedback| {
            let mut m = Matches {
                names: vec!["memory.search", "memory.recall"],
                page_size: SHORTLIST,
            };
            f.rerank("memory", &mut m);
            m.names[0]
        };
        assert_eq!(rank(&mut f), "memory.search");
        assert_eq!(rank(&mut f), "memory.recall");
        f.record("memory.recall", true, &[]);
        assert_eq!(rank(&mut f), "memory.recall");
        for _ in 0..20 {
            f.record("memory.recall", false, &[]);
        }
        assert_eq!(rank(&mut f), "memory.search");
        let mut m = Matches {
            names: vec!["memory.search", "memory.store"],
            page_size: SHORTLIST,
        };
        f.rerank("memory", &mut m);
        assert_eq!(m.names[0], "memory.search");
    }
}
