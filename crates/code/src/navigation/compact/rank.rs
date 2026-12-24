//! Greedy maximal marginal relevance. The order is independent of the cap.
//! Count new lines only, updating the remaining costs after each selection.
use super::*;
impl Role {
    fn partner(self) -> Self {
        match self {
            Self::Definition => Self::Call,
            Self::Call | Self::Test | Self::Use => Self::Definition,
            Self::Write => Self::Read,
            Self::Read => Self::Write,
        }
    }
}

impl Plan {
    pub(super) fn order(&self) -> Vec<(usize, usize)> {
        self.rank(&mut Vec::new(), 3, 64, HashSet::new())
    }

    pub(super) fn order_blocks(
        &self,
        boundaries: &mut Vec<usize>,
        definitions: impl Iterator<Item = usize>,
    ) -> Vec<(usize, usize)> {
        // Reciprocal rank fusion (Cormack, Clarke & Büttcher, SIGIR 2009).
        // Only fuse competing shortlists. One vote per file per channel,
        // irrespective of how many methods or overlapping spans it contains.
        let direct: HashSet<_> = self
            .items
            .iter()
            .filter(|e| e.origin == Origin::Search)
            .map(|e| e.file)
            .collect();
        let mut seen = HashSet::new();
        let functions: Vec<_> = definitions
            .filter(|file| direct.contains(file) && seen.insert(*file))
            .take(self.limit)
            .collect();
        let mut pool = HashSet::new();
        if !functions.is_empty() && self.limit > 0 {
            let mut statements: Vec<_> = self.items.iter().collect();
            statements.sort_by(|a, b| b.score.total_cmp(&a.score));
            seen.clear();
            let statements = statements
                .into_iter()
                .map(|e| e.file)
                .filter(|f| seen.insert(*f))
                .take(self.limit);
            // Scale smoothing to the available window. Stable ties retain
            // statement order, including when there is only one file slot.
            let mut votes = vec![0.; self.files.len()];
            let mut files = Vec::new();
            for channel in [statements.collect::<Vec<_>>(), functions] {
                for (i, file) in channel.into_iter().enumerate() {
                    if votes[file] == 0. {
                        files.push(file);
                    }
                    votes[file] += 1. / (self.limit as f64 + i as f64 + 1.);
                }
            }
            if files.len() > self.limit {
                files.sort_by(|&a, &b| votes[b].total_cmp(&votes[a]));
                pool.extend(files.into_iter().take(self.limit));
            }
        }
        self.rank(boundaries, 8, 132, pool)
    }

    fn rank(
        &self,
        boundaries: &mut Vec<usize>,
        max_gap: usize,
        gap_bytes: usize,
        mut files: HashSet<usize>,
    ) -> Vec<(usize, usize)> {
        if self.limit == 0 {
            return Vec::new();
        }
        let mut order = vec![];
        // Intern the static keys once. The greedy loop only needs bit
        // tests for coverage and role affinity, not a hash per candidate.
        let mut ids = HashMap::new();
        let mut roles = 0u32;
        let mut covered = self
            .files
            .iter()
            .map(|f| vec![false; f.lines.len() + 2])
            .collect::<Vec<_>>();
        let mut remaining = self
            .items
            .iter()
            .filter(|e| files.len() < self.limit || files.contains(&e.file))
            .map(|e| {
                let next = ids.len();
                let id = *ids.entry(e.symbol.as_str()).or_insert(next);
                (e, e.cost, 0f32, id)
            })
            .collect::<Vec<_>>();
        let mut symbols = vec![0u32; ids.len()];
        while !remaining.is_empty() && order.len() < 4096 {
            let gain = |&(e, cost, overlap, id): &(&Evidence, usize, f32, usize)| {
                let paired = symbols[id] & (1 << e.role.partner() as u32) != 0;
                let novelty = if roles & (1 << e.role as u32) != 0 {
                    0.
                } else {
                    5.
                };
                let confidence = if e.origin == Origin::Graph {
                    (e.confidence - 1.) * 25. - 14.
                } else {
                    0.
                };
                let affinity = if paired {
                    6.
                } else if roles & (1 << e.role.partner() as u32) != 0 {
                    2.
                } else {
                    0.
                };
                // A fresh range pays for a handle and coordinates. Adjacent
                // blocks can share those fields with an existing selection.
                let adjacent = covered.get(e.file).is_some_and(|rows| {
                    rows.get(e.start.saturating_sub(1))
                        .copied()
                        .unwrap_or(false)
                        || rows.get(e.end + 1).copied().unwrap_or(false)
                });
                let overhead = if adjacent || overlap > 0. { 0 } else { 40 };
                e.score + affinity + novelty + confidence
                    - 9. * overlap
                    - 0.48 * ((cost + overhead) as f32).sqrt()
            };
            let Some((i, value)) = remaining
                .iter()
                .enumerate()
                .map(|(i, r)| (i, gain(r)))
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            else {
                break;
            };
            if value < 12. {
                break;
            }
            let (best, _, _, id) = remaining.swap_remove(i);
            roles |= 1 << best.role as u32;
            symbols[id] |= 1 << best.role as u32;
            files.insert(best.file);
            let mut new = vec![];
            // A few short intervening lines can cost less than a second
            // range header. Include them in the plan before measuring it.
            let lines = &self.files[best.file].lines;
            // Evidence coordinates are digest-verified, but clamp anyway:
            // a stale range must degrade, not panic the whole plan.
            let mut start = best.start.clamp(1, lines.len().max(1));
            let mut end = best.end.clamp(start, lines.len().max(start));
            for gap in 1..=max_gap {
                if start > gap + 1
                    && covered[best.file][start - gap - 1]
                    && lines[start - gap - 2].len() <= 1024
                    && lines[start - gap - 1..start - 1]
                        .iter()
                        .map(String::len)
                        .sum::<usize>()
                        <= gap_bytes
                {
                    start -= gap;
                    break;
                }
            }
            for gap in 1..=max_gap {
                if end + gap < lines.len()
                    && covered[best.file][end + gap + 1]
                    && lines[end + gap].len() <= 1024
                    && lines[end..end + gap].iter().map(String::len).sum::<usize>() <= gap_bytes
                {
                    end += gap;
                    break;
                }
            }
            for (n, used) in covered[best.file]
                .iter_mut()
                .enumerate()
                .take(end + 1)
                .skip(start)
            {
                if !std::mem::replace(used, true) {
                    order.push((best.file, n));
                    new.push((n, 1 + self.files[best.file].lines[n - 1].len() / 3));
                }
            }
            if !new.is_empty() {
                boundaries.push(order.len());
            }
            remaining.retain_mut(|(e, cost, overlap, _)| {
                if files.len() == self.limit && !files.contains(&e.file) {
                    return false;
                }
                if best.file == e.file && start <= e.end && e.start <= end {
                    for &(n, c) in &new {
                        if (e.start..=e.end).contains(&n) {
                            *cost = cost.saturating_sub(c);
                        }
                    }
                    *overlap = 1. - *cost as f32 / e.cost as f32;
                }
                *cost > 0
            });
        }
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_retrieval_and_statement_files_within_one_limit() {
        let mut plan = Plan {
            project: ".".into(),
            head: None,
            id: String::new(),
            files: (0..5)
                .map(|i| File {
                    path: format!("{i}.rs"),
                    hash: String::new(),
                    lines: vec!["work();".into()],
                })
                .collect(),
            items: (0..4)
                .map(|file| Evidence {
                    file,
                    start: 1,
                    end: 1,
                    symbol: format!("f{file}"),
                    role: Role::Definition,
                    origin: Origin::Search,
                    confidence: 1.,
                    score: 100. - 10. * file as f32,
                    cost: 3,
                })
                .collect(),
            trace_items: vec![],
            limit: 2,
            semantic: false,
            offline: false,
        };
        // A path without evidence consumes no slot. The best statement
        // remains first even if another file wins the function ranking.
        let mut ends = vec![];
        let order = plan.order_blocks(&mut ends, [4, 3, 3, 2].into_iter());
        assert_eq!(order, [(0, 1), (3, 1)]);
        assert_eq!(ends, [1, 2]);
        assert_eq!(plan.order(), [(0, 1), (1, 1)]);
        assert_eq!(
            plan.order_blocks(&mut vec![], [0, 1].into_iter()),
            plan.order()
        );
        // A lower-ranked statement can contribute an independent vote.
        // Duplicate definitions cannot crowd a consensus file out of a small page.
        assert_eq!(
            plan.order_blocks(&mut vec![], [3, 3, 1].into_iter()),
            [(0, 1), (1, 1)]
        );
        plan.limit = 1;
        assert_eq!(plan.order_blocks(&mut vec![], [3].into_iter()), [(0, 1)]);
        plan.limit = 0;
        assert!(plan.order_blocks(&mut vec![], [3].into_iter()).is_empty());
    }
}
