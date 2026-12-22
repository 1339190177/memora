//! Partial automatic indexes only. Calibrate dense ranks before fusion and
//! retain a bounded amount of corroborated evidence through diversification.
use super::Scores;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Legacy,
    #[cfg(feature = "partial-bench")]
    Calibrated,
    Stable,
}

pub(super) struct Fusion {
    coverage: f32,
    mode: Mode,
}

impl Fusion {
    pub fn new(coverage: f32, eligible: bool) -> Self {
        let mode = if eligible && coverage > 0. && coverage < 1. {
            match std::env::var("MEMORA_PARTIAL_FUSION").as_deref() {
                Ok("stable") => Mode::Stable,
                #[cfg(feature = "partial-bench")]
                Ok("calibrated") => Mode::Calibrated,
                _ => Mode::Legacy,
            }
        } else {
            Mode::Legacy
        };
        Self { coverage, mode }
    }

    pub fn disable(&mut self) {
        self.mode = Mode::Legacy;
    }

    // In a uniform sample of fraction c, the r-th observed neighbour
    // would rank around r/c. Scheduled coverage is nonuniform, so use
    // this as a smooth heuristic only within the dense vote.
    pub fn vote(&self, weight: f32, rank: usize) -> f32 {
        if self.mode == Mode::Legacy {
            weight * self.coverage * super::recall::rr(rank)
        } else {
            weight * (10. / (9. + rank as f32 / self.coverage))
        }
    }

    pub fn guards(
        &self,
        ranked: &[(f32, i64)],
        dense: &HashMap<i64, usize>,
        scores: &Scores,
        limit: usize,
    ) -> Vec<i64> {
        if self.mode != Mode::Stable || limit < 6 {
            return Vec::new();
        }
        // Reserve the fused head regardless of the channel that won it.
        // A second source of support is needed for lower-ranked entries.
        ranked
            .iter()
            .take(limit.saturating_mul(4))
            .enumerate()
            .filter_map(|(i, &(_, id))| {
                let rank = dense.get(&id).copied().unwrap_or(usize::MAX);
                let c = &scores[&id];
                (c.file.is_some()
                    && !c.test
                    && (i < limit.div_ceil(2) || rank <= 2 || (i < limit && rank <= limit)))
                    .then_some(id)
            })
            .collect()
    }
}

// The two semantic leaders may reclaim tail positions. Never substitute
// for a lexical-only winner, a semantic page winner, or the fused head.
// File verification and snippet selection still run on the normal path.
pub(super) fn restore(
    ranked: &mut [(f32, i64)],
    guards: &[i64],
    dense: &HashMap<i64, usize>,
    limit: usize,
) {
    if guards.is_empty() || ranked.len() <= limit {
        return;
    }
    let mut slots = (limit.div_ceil(2)..limit).rev();
    for &id in guards {
        if !matches!(dense.get(&id), Some(1 | 2)) {
            continue;
        }
        let Some(pos) = ranked
            .iter()
            .take(limit.saturating_mul(4))
            .position(|&(_, key)| key == id)
        else {
            continue;
        };
        if pos < limit {
            continue;
        }
        let Some(slot) = slots.find(|&i| {
            let key = ranked[i].1;
            dense.get(&key).is_some_and(|&rank| rank > limit) && !guards.contains(&key)
        }) else {
            break;
        };
        ranked.swap(slot, pos);
        ranked[limit..=pos].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Candidate;

    #[test]
    fn coverage_calibration_is_monotone_and_preserves_full_votes() {
        for rank in [1, 3, 10, 100] {
            let full = super::super::recall::rr(rank);
            assert_eq!(Fusion::new(1., true).vote(1., rank), full);
            assert_eq!(Fusion::new(0., true).vote(1., rank), 0.);
            assert_eq!(Fusion::new(0.5, false).vote(1., rank), 0.5 * full);
            let mut fusion = Fusion {
                coverage: 0.5,
                mode: Mode::Stable,
            };
            let vote = fusion.vote(1., rank);
            assert_eq!(vote, super::super::recall::rr(2 * rank));
            assert!(vote > 0.5 * full && vote < full);
            fusion.coverage = 0.75;
            assert!(fusion.vote(1., rank) > vote);
            fusion.disable();
            assert_eq!(fusion.vote(1., rank), 0.75 * full);
        }
    }

    #[test]
    fn fused_head_and_semantic_leaders_are_guarded_even_without_lexical_overlap() {
        let fusion = Fusion {
            coverage: 0.5,
            mode: Mode::Stable,
        };
        let ranked: Vec<_> = (1..=25).map(|i| (1., i)).collect();
        let mut scores: Scores = (1..=25)
            .map(|id| {
                (
                    id,
                    Candidate {
                        file: Some(id),
                        ..Default::default()
                    },
                )
            })
            .collect();
        scores.get_mut(&2).unwrap().test = true;
        scores.get_mut(&3).unwrap().file = None;
        let dense = HashMap::from([(2, 3), (3, 4), (4, 13), (5, 6), (7, 5), (8, 1), (25, 2)]);
        assert_eq!(fusion.guards(&ranked, &dense, &scores, 6), [1, 5, 8]);
        assert!(fusion.guards(&ranked, &dense, &scores, 5).is_empty());
    }

    #[test]
    fn lexical_only_slots_and_dense_page_winners_cannot_be_evicted() {
        let mut ranked: Vec<_> = (1..=10).map(|i| (1., i)).collect();
        let before = ranked.clone();
        let dense = HashMap::from([(5, 4), (7, 6), (9, 1)]);
        restore(&mut ranked, &[9], &dense, 8);
        assert_eq!(before, ranked);
    }

    #[test]
    fn at_most_two_rescues_keep_the_head_and_do_not_duplicate_a_symbol() {
        let mut ranked: Vec<_> = (1..=20).map(|i| (1., i)).collect();
        let before = ranked.clone();
        let dense = HashMap::from([(6, 9), (7, 10), (8, 16), (10, 1), (11, 2), (12, 3)]);
        restore(&mut ranked, &[8, 10, 11, 12], &dense, 8);
        assert_eq!(&ranked[..5], &before[..5]);
        assert_eq!(ranked[7], before[7]);
        assert!(ranked[..8].contains(&before[9]) && ranked[..8].contains(&before[10]));
        ranked.sort_by_key(|&(_, id)| id);
        assert_eq!(ranked, before);
    }
}
