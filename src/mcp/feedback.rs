//! Bounded, connection-local evidence. Never retain task text or arguments.
use super::search::{Matches, SHORTLIST};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Feedback {
    previous_read: Option<String>,
    suggested: &'static [&'static str],
    transitions: HashMap<String, HashMap<String, u8>>,
    outcomes: HashMap<String, (u8, u8)>,
    last: Option<(blake3::Hash, String)>,
}

impl Feedback {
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
