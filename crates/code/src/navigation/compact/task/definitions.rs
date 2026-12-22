//! Reconcile symbol ranking with the per-statement plan after history and
//! memory have taken their shares. The runtime owns the wire format and cost.
use super::*;

pub(super) struct Definition {
    pub(super) file: usize,
    start: usize,
    end: usize,
}

pub(super) fn ranked(plan: &Plan, result: &Results) -> Vec<Definition> {
    // A path supplied by the caller already anchors the source order.
    if plan.items.iter().any(|e| e.origin == Origin::Explicit) {
        return vec![];
    }
    result
        .hits
        .iter()
        .filter_map(|hit| {
            let loc = &hit.location;
            if loc.kind != "function" {
                return None;
            }
            let hash = result.checked.get(&loc.path)?.as_ref()?;
            let file = plan
                .files
                .iter()
                .position(|f| f.path == loc.path && f.hash == *hash)?;
            Some(Definition {
                file,
                start: loc.start,
                end: loc.end,
            })
        })
        .collect()
}

impl TaskPlan {
    /// Balance competing views by marginal cost. A leading statement block
    /// already included in a complete definition needs no second reservation.
    /// Promote only coordinates that survived verification and ranking.
    pub fn prioritize_functions(
        &mut self,
        bytes: usize,
        tokens: Option<usize>,
        mut charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<()> {
        if self.functions.is_empty() {
            return Ok(());
        }
        let mut remaining_bytes = bytes;
        let mut remaining_tokens = tokens;
        let mut available: HashSet<_> = self.order.iter().copied().collect();
        let mut order = Vec::with_capacity(self.lines());
        let mut boundaries = vec![];
        for (index, &Definition { file, start, end }) in self.functions.iter().enumerate() {
            if start >= end || !(start..=end).all(|n| available.contains(&(file, n))) {
                continue;
            }
            // A lower-ranked definition must also fit an equal share of
            // the source budget among all candidates through its rank.
            let rank = index + 1;
            let byte_cap = remaining_bytes.min(bytes / rank);
            let f = &self.plan.files[file];
            let lines = &f.lines[start - 1..end];
            if lines.iter().map(String::len).sum::<usize>() > byte_cap {
                continue;
            }
            let block: Vec<_> = (start..=end).map(|n| (file, n)).collect();
            let (size, cost) = charge(self.plan.render(&block)?)?;
            if size > byte_cap || tokens.is_some_and(|n| cost > n / rank) {
                continue;
            }
            if remaining_tokens.is_some_and(|limit| cost > limit) {
                continue;
            }
            let after_bytes = remaining_bytes - size;
            let after_tokens = remaining_tokens.map(|limit| limit - cost);
            // Match the cumulative wire cost for competing statements. Once
            // either budget is contested, accept only a whole definition
            // already leading the remaining statement queue. This may restore
            // source order but cannot displace a different statement.
            let competing = after_bytes < bytes - after_bytes
                || tokens
                    .zip(after_tokens)
                    .is_some_and(|(total, left)| left < total - left);
            if competing
                && !self
                    .order
                    .iter()
                    .filter(|p| available.contains(*p))
                    .take(block.len())
                    .all(|&(f, n)| f == file && (start..=end).contains(&n))
            {
                continue;
            }
            remaining_tokens = after_tokens;
            remaining_bytes = after_bytes;
            for coord in block {
                available.remove(&coord);
                order.push(coord);
            }
            boundaries.push(order.len());
        }
        if order.is_empty() {
            return Ok(());
        }
        let mut start = 0;
        for &end in &self.boundaries {
            let previous = order.len();
            order.extend(
                self.order[start..end]
                    .iter()
                    .filter(|p| available.contains(*p)),
            );
            if order.len() > previous {
                boundaries.push(order.len());
            }
            start = end;
        }
        debug_assert_eq!(order.len(), self.lines());
        self.order = order;
        self.boundaries = boundaries;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> TaskPlan {
        let file = File {
            path: "src/名字.rs".into(),
            hash: "fixture".into(),
            lines: (1..=9).map(|n| format!("line {n}")).collect(),
        };
        TaskPlan {
            snapshot: None,
            plan: Plan {
                head: None,
                id: String::new(),
                project: ".".into(),
                files: vec![file],
                items: vec![],
                limit: 1,
                semantic: false,
                offline: false,
            },
            functions: [(4, 6), (1, 3), (2, 3), (7, 9)]
                .into_iter()
                .map(|(start, end)| Definition {
                    file: 0,
                    start,
                    end,
                })
                .collect(),
            // The last function has a hole. Never fill it from the file.
            order: [1, 4, 7, 2, 3, 9, 5, 6].map(|n| (0, n)).to_vec(),
            boundaries: vec![1, 2, 3, 5, 6, 8],
            files: vec![],
            symbols: vec![],
            source_first: false,
        }
    }

    #[test]
    fn promote_once_and_preserve_other_blocks_and_handles() -> Result<()> {
        let mut page = task();
        let before = page.page(0..page.lines())?.entries.remove(0);
        let mut charged = Vec::new();
        page.prioritize_functions(1024, Some(512), |block| {
            let r = &block.entries[0].ranges[0];
            charged.push((r.start, r.end));
            Ok((180, 60))
        })?;
        assert_eq!(charged, [(4, 6), (1, 3)]);
        assert_eq!(page.order, [4, 5, 6, 1, 2, 3, 7, 9].map(|n| (0, n)));
        assert_eq!(page.boundaries, [3, 6, 7, 8]);
        let after = page.page(0..page.lines())?.entries.remove(0);
        assert_eq!(serde_json::to_value(before)?, serde_json::to_value(after)?);
        Ok(())
    }

    #[test]
    fn shared_definition_can_exceed_a_split_but_not_the_wire_budget() -> Result<()> {
        for (bytes, tokens, accepted) in [
            (210, Some(70), true),
            (210, None, true),
            (209, None, false),
            (210, Some(69), false),
        ] {
            let mut page = task();
            page.functions.truncate(1);
            page.order = [6, 4, 5, 1, 7, 2, 3, 9].map(|n| (0, n)).to_vec();
            let before = page.order.clone();
            page.prioritize_functions(bytes, tokens, |_| Ok((210, 70)))?;
            if accepted {
                assert_eq!(&page.order[..3], &[(0, 4), (0, 5), (0, 6)]);
                assert_eq!(&page.order[3..], &before[3..]);
            } else {
                assert_eq!(page.order, before);
            }
        }
        Ok(())
    }

    #[test]
    fn partial_agreement_cannot_spend_another_statements_reservation() -> Result<()> {
        let mut page = task();
        page.functions.truncate(1);
        page.order.swap(0, 1);
        let before = page.order.clone();
        page.prioritize_functions(419, None, |_| Ok((210, 0)))?;
        assert_eq!(page.order, before);
        Ok(())
    }

    #[test]
    fn late_definition_must_fit_its_share_even_when_earlier_ones_were_skipped() -> Result<()> {
        for (bytes, tokens) in [(600, None), (1024, Some(180))] {
            let mut page = task();
            // The first two offers are too expensive. A third that would
            // fit the entire promotion pool cannot use it on its own.
            page.prioritize_functions(bytes, tokens, |block| {
                Ok(if block.entries[0].ranges[0].start == 2 {
                    (201, 61)
                } else {
                    (1024, 512)
                })
            })?;
            assert_eq!(page.order, task().order);
            page.prioritize_functions(bytes, tokens, |block| {
                Ok(if block.entries[0].ranges[0].start == 2 {
                    (200, 60)
                } else {
                    (1024, 512)
                })
            })?;
            assert_eq!(&page.order[..2], &[(0, 2), (0, 3)]);
        }
        Ok(())
    }

    #[test]
    fn check_both_shares_skip_oversize_and_keep_ranked_tail() -> Result<()> {
        for (bytes, tokens) in [(400, None), (1024, Some(120))] {
            let mut page = task();
            page.prioritize_functions(bytes, tokens, |block| {
                Ok(if block.entries[0].ranges[0].start == 4 {
                    (201, 61)
                } else {
                    (200, 60)
                })
            })?;
            assert_eq!(page.order, [1, 2, 3, 4, 7, 9, 5, 6].map(|n| (0, n)));
            assert_eq!(page.boundaries, [3, 4, 5, 6, 8]);
        }
        let mut page = task();
        page.prioritize_functions(1024, Some(100), |_| Ok((200, 51)))?;
        assert_eq!(page.order, task().order);
        assert_eq!(page.boundaries, task().boundaries);
        Ok(())
    }
}
