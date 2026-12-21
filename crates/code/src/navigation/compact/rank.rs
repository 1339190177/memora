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
        self.rank(&mut Vec::new(), 3, 64)
    }

    pub(super) fn order_blocks(&self, boundaries: &mut Vec<usize>) -> Vec<(usize, usize)> {
        // Adjacent lines share a single path, handle and JSON header.
        self.rank(boundaries, 8, 132)
    }

    fn rank(
        &self,
        boundaries: &mut Vec<usize>,
        max_gap: usize,
        gap_bytes: usize,
    ) -> Vec<(usize, usize)> {
        let mut order = vec![];
        let mut files = HashSet::new();
        let mut symbols = HashSet::new();
        let mut roles = HashSet::new();
        let mut covered = HashSet::new();
        let mut remaining = self
            .items
            .iter()
            .map(|e| (e, e.cost, 0f32))
            .collect::<Vec<_>>();
        while !remaining.is_empty() && order.len() < 4096 {
            let gain = |&(e, cost, overlap): &(&Evidence, usize, f32)| {
                let paired = symbols.contains(&(e.symbol.as_str(), e.role.partner()));
                let novelty = if roles.contains(&e.role) { 0. } else { 5. };
                let confidence = if e.origin == Origin::Graph {
                    (e.confidence - 1.) * 25. - 14.
                } else {
                    0.
                };
                let affinity = if paired {
                    6.
                } else if roles.contains(&e.role.partner()) {
                    2.
                } else {
                    0.
                };
                // A fresh range pays for a handle and coordinates. Adjacent
                // blocks can share those fields with an existing selection.
                let adjacent = covered.contains(&(e.file, e.start - 1))
                    || covered.contains(&(e.file, e.end + 1));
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
            let (best, _, _) = remaining.swap_remove(i);
            roles.insert(best.role);
            symbols.insert((best.symbol.as_str(), best.role));
            files.insert(best.file);
            let mut new = vec![];
            // A few short intervening lines can cost less than a second
            // range header. Include them in the plan before measuring it.
            let mut start = best.start;
            let mut end = best.end;
            let lines = &self.files[best.file].lines;
            for gap in 1..=max_gap {
                if start > gap + 1
                    && covered.contains(&(best.file, start - gap - 1))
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
                if covered.contains(&(best.file, end + gap + 1))
                    && lines[end + gap].len() <= 1024
                    && lines[end..end + gap].iter().map(String::len).sum::<usize>() <= gap_bytes
                {
                    end += gap;
                    break;
                }
            }
            for n in start..=end {
                if covered.insert((best.file, n)) {
                    order.push((best.file, n));
                    new.push((n, 1 + self.files[best.file].lines[n - 1].len() / 3));
                }
            }
            if !new.is_empty() {
                boundaries.push(order.len());
            }
            remaining.retain_mut(|(e, cost, overlap)| {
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
