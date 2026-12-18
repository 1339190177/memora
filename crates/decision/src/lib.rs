//! Bounded retrieval policy. The host owns snapshots, model I/O and graph traversal.
//! Like Worker's System 1 runtime, each observation admits a finite action and
//! each dispatched prediction spends a step. R2 supplies probabilities only.

pub const WINDOW: usize = 12;
pub const FRONTIER: usize = 6;

#[derive(Debug, PartialEq)]
pub enum Decision {
    Keep,
    Expand(Vec<usize>),
    Order(Vec<usize>),
}

pub struct DecisionLoop {
    head: Vec<f32>,
    expand: bool,
    wide: bool,
    done: bool,
}

impl DecisionLoop {
    pub fn new(expand: bool) -> Self {
        Self {
            head: Vec::new(),
            expand,
            wide: false,
            done: false,
        }
    }

    /// For Noul, consult the next window only when all head scores are weak.
    pub fn noul() -> Self {
        Self {
            wide: true,
            ..Self::new(true)
        }
    }

    /// One complete, validated response per step. Never expand a second hop.
    pub fn observe(&mut self, scores: &[f32]) -> Decision {
        if self.done {
            return Decision::Keep;
        }
        self.done = true;
        let first = self.head.is_empty();
        let limit = if first || self.wide { WINDOW } else { FRONTIER };
        if scores.is_empty()
            || scores.len() > limit
            || scores.iter().any(|p| !(0.0..=1.0).contains(p))
        {
            return Decision::Keep;
        }
        if first {
            self.head.extend_from_slice(scores);
            let mut seeds: Vec<_> = (0..scores.len()).collect();
            seeds.sort_by(|&i, &j| scores[j].total_cmp(&scores[i]));
            let best = scores[seeds[0]];
            let margin = best - seeds.get(1).map_or(0., |&i| scores[i]);
            let uncertain = if self.wide {
                best < 0.35
            } else {
                !(best >= 0.75 && margin >= 0.25)
            };
            if self.expand && uncertain {
                self.done = false;
                seeds.truncate(3);
                return Decision::Expand(seeds);
            }
            self.finish(&[])
        } else {
            self.finish(scores)
        }
    }

    pub fn no_progress(self) -> Decision {
        if self.done {
            return Decision::Keep;
        }
        self.finish(&[])
    }

    // Keep the initial normalized rank fixed. New graph candidates receive
    // the prior of the last original candidate and must win on evidence.
    fn finish(&self, graph: &[f32]) -> Decision {
        let n = self.head.len();
        if n == 0 || self.head.iter().chain(graph).copied().fold(0., f32::max) < 0.1 {
            return Decision::Keep;
        }
        let scores: Vec<_> = self
            .head
            .iter()
            .chain(graph)
            .enumerate()
            .map(|(i, p)| 0.5 * (1.0 - i.min(n - 1) as f32 / n as f32 + p))
            .collect();
        let mut order: Vec<_> = (0..scores.len()).collect();
        order.sort_by(|&i, &j| scores[j].total_cmp(&scores[i]));
        Decision::Order(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_expansion_keeps_initial_priors() {
        let mut policy = DecisionLoop::new(true);
        assert_eq!(
            policy.observe(&[0.2, 0.4, 0.3, 0.1]),
            Decision::Expand(vec![1, 2, 0])
        );
        assert_eq!(policy.observe(&[1.]), Decision::Order(vec![4, 0, 1, 2, 3]));
    }
    #[test]
    fn no_replay_after_stop() {
        let mut policy = DecisionLoop::new(true);
        assert_eq!(policy.observe(&[0.1, 0.2]), Decision::Expand(vec![1, 0]));
        assert_eq!(policy.observe(&[0.2]), Decision::Order(vec![0, 1, 2]));
        assert_eq!(policy.observe(&[1.0]), Decision::Keep);
        let mut policy = DecisionLoop::new(true);
        assert_eq!(policy.observe(&[0.9, 0.1]), Decision::Order(vec![0, 1]));
        assert_eq!(policy.observe(&[1.0]), Decision::Keep);
    }
    #[test]
    fn early_stop_and_abstention() {
        assert_eq!(
            DecisionLoop::new(true).observe(&[0.05, 0.9]),
            Decision::Order(vec![1, 0])
        );
        for vals in [&[0.01, 0.02], &[0.1, f32::NAN], &[-0.1, 1.1]] {
            assert_eq!(DecisionLoop::new(false).observe(vals), Decision::Keep);
        }
    }

    #[test]
    fn noul_consults_at_most_one_additional_window() {
        let mut policy = DecisionLoop::noul();
        assert_eq!(policy.observe(&[0.35, 0.34]), Decision::Order(vec![0, 1]));
        assert_eq!(policy.observe(&[0.99]), Decision::Keep);
        let mut policy = DecisionLoop::noul();
        assert!(matches!(policy.observe(&[0.; WINDOW]), Decision::Expand(_)));
        let mut next = [0.; WINDOW];
        next[WINDOW - 1] = 1.;
        let Decision::Order(order) = policy.observe(&next) else {
            panic!("strong second window")
        };
        assert_eq!(order[0], WINDOW * 2 - 1);
        assert_eq!(policy.observe(&next), Decision::Keep);
        let mut policy = DecisionLoop::noul();
        assert!(matches!(policy.observe(&[0.02]), Decision::Expand(_)));
        assert_eq!(policy.no_progress(), Decision::Keep);
    }
}
