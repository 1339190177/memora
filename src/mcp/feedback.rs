//! Bounded, connection-local evidence. Never retain task text or arguments.
use super::search::{Matches, SHORTLIST};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Feedback {
    outcomes: HashMap<String, (u8, u8)>,
    last: Option<(blake3::Hash, String)>,
}

impl Feedback {
    pub fn record(&mut self, name: &str, success: bool) {
        self.last = None;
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
            || !matches.names.iter().all(|n| {
                matches!(
                    n.split_once('.').map(|p| p.1),
                    Some(
                        "list"
                            | "search"
                            | "recall"
                            | "query"
                            | "get"
                            | "show"
                            | "explain"
                            | "inspect"
                            | "expand"
                            | "def"
                            | "neighbors"
                            | "impact"
                            | "history"
                            | "for_commit"
                            | "for_pr"
                    )
                )
            })
        {
            return;
        }
        let hash = blake3::hash(query.as_bytes());
        let skipped = last.filter(|(h, _)| *h == hash);
        matches.names.sort_by_cached_key(|&name| {
            let (wins, total) = self.outcomes.get(name).copied().unwrap_or_default();
            let rate = (u16::from(wins) + 1) * 100 / (u16::from(total) + 2);
            let penalty = if skipped.as_ref().is_some_and(|(_, n)| n == name) {
                20
            } else {
                0
            };
            std::cmp::Reverse(rate.saturating_sub(penalty))
        });
        self.last = Some((hash, matches.names[0].into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
