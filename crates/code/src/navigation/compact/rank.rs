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
                    (e.confidence - 1.) * 25.
                } else {
                    0.
                };
                let affinity = if paired {
                    10.
                } else if roles.contains(&e.role.partner()) {
                    2.
                } else {
                    0.
                };
                e.score + affinity + novelty + confidence
                    - 20. * overlap
                    - 0.52 * (cost as f32).sqrt()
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
            for n in best.start..=best.end {
                if covered.insert((best.file, n)) {
                    order.push((best.file, n));
                    new.push((n, 1 + self.files[best.file].lines[n - 1].len() / 3));
                }
            }
            remaining.retain_mut(|(e, cost, overlap)| {
                if files.len() == self.limit && !files.contains(&e.file) {
                    return false;
                }
                if best.file == e.file && best.start <= e.end && e.start <= best.end {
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
