//! Bounded, connection-local evidence. Never retain task text or arguments.
use super::search::{Matches, SHORTLIST};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Feedback {
    previous_read: Option<String>,
    outcomes: HashMap<String, (u8, u8)>,
    last: Option<(blake3::Hash, String)>,
}

impl Feedback {
    pub fn record(&mut self, name: &str, success: bool) {
        self.last = None;
        self.previous_read =
            (success && super::search::rankable_read(name)).then(|| name.to_owned());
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
            let follows = matches!(
                (self.previous_read.as_deref(), name),
                (Some("checkpoint.list"), "checkpoint.show")
                    | (Some("knowledge.query"), "knowledge.inspect")
                    | (Some("knowledge.inspect"), "knowledge.expand")
                    | (Some("session_handoff.list"), "session_handoff.get")
                    | (Some("handoff.list"), "handoff.get")
                    | (Some("memory.search" | "memory.list"), "memory.explain")
                    | (Some("code.context"), "code.read")
            );
            let penalty = if skipped.as_ref().is_some_and(|(_, n)| n == name) {
                20
            } else {
                0
            };
            std::cmp::Reverse((rate.saturating_sub(penalty), follows))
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
        f.record("knowledge.query", true);
        let mut m = Matches {
            names: vec!["knowledge.expand", "knowledge.inspect"],
            page_size: SHORTLIST,
        };
        f.rerank("knowledge", &mut m);
        assert_eq!(m.names[0], "knowledge.inspect");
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
        f.record("memory.recall", true);
        assert_eq!(rank(&mut f), "memory.recall");
        for _ in 0..20 {
            f.record("memory.recall", false);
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
