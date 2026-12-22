//! One independent nearest-neighbour list for SQLite, cached briefs and
//! manually encoded passages. Select distinct symbols before lexical fusion.
use super::Scores;

#[derive(Default)]
pub(super) struct Dense(Vec<(i64, Option<i64>, f32)>);

impl Dense {
    pub(super) fn push(&mut self, id: i64, chunk: Option<i64>, sim: f32) {
        if sim.is_finite() {
            self.0.push((id, chunk, sim.min(1.)));
        }
    }

    pub(super) fn merge(mut self, scores: &mut Scores, budget: usize) {
        let rows = &mut self.0;
        if rows.is_empty() {
            return;
        }
        rows.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.1.unwrap_or(i64::MAX).cmp(&b.1.unwrap_or(i64::MAX)))
        });
        rows.dedup_by_key(|r| r.0);
        // Retain the existing absolute acceptance level. A weak but distinct
        // positive neighbour can also qualify relative to this project's
        // background. A flat or singleton weak distribution gives no evidence.
        let n = rows.len() as f64;
        let mean = rows.iter().map(|r| f64::from(r.2)).sum::<f64>() / n;
        let variance = rows
            .iter()
            .map(|r| (f64::from(r.2) - mean).powi(2))
            .sum::<f64>()
            / n;
        let cutoff = (mean + 2. * variance.sqrt()) as f32;
        rows.retain(|r| r.2 >= 0.3 || (r.2 > cutoff.max(0.) && variance > 0.));
        if rows.len() > budget {
            rows.select_nth_unstable_by(budget, |a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        }
        for (i, &(symbol, chunk, sim)) in rows.iter().enumerate() {
            if i < budget || scores.contains_key(&symbol) {
                let c = scores.entry(symbol).or_default();
                c.similarity = Some(sim);
                c.semantic_chunk = chunk;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_distinct_neighbor_survives_without_lexical_overlap() {
        let mut dense = Dense::default();
        for id in 0..20 {
            dense.push(id, None, 0.12);
        }
        dense.push(21, Some(8), 0.24);
        dense.push(22, None, f32::NAN);
        let mut scores = Scores::new();
        dense.merge(&mut scores, 1);
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[&21].semantic_chunk, Some(8));
        Dense(vec![(1, None, 0.15); 10]).merge(&mut scores, 1);
        assert_eq!(scores.len(), 1);
    }

    #[test]
    fn pruning_keeps_distinct_definitions_lexical_tail_and_best_chunk() {
        let mut scores = Scores::new();
        scores.entry(7).or_default().lexical = Some(1);
        Dense(vec![
            (1, None, 0.9),
            (1, Some(5), 0.9),
            (1, Some(2), 0.9),
            (3, None, 0.8),
            (2, None, 0.8),
            (7, None, 0.35),
            (4, None, 0.51),
        ])
        .merge(&mut scores, 2);
        assert_eq!(scores.len(), 3);
        assert_eq!(scores[&1].semantic_chunk, Some(2));
        assert_eq!(scores[&2].similarity, Some(0.8));
        assert_eq!(scores[&7].similarity, Some(0.35));
    }
}
