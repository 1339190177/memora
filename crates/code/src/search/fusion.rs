//! Automatic indexes. Calibrate dense ranks before fusion and
//! retain a bounded amount of corroborated evidence through diversification.
use super::{Candidate, Scores};
use anyhow::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Legacy,
    #[cfg(feature = "partial-bench")]
    Calibrated,
    #[cfg(feature = "partial-bench")]
    Fading,
    Stable,
    Balanced,
    Continuous,
}

pub(super) struct Fusion {
    coverage: f32,
    mode: Mode,
}

impl Fusion {
    pub fn new(coverage: f32, eligible: bool) -> Self {
        let setting = std::env::var("MEMORA_PARTIAL_FUSION");
        Self::configured(coverage, eligible, setting.as_deref().ok())
    }

    fn configured(coverage: f32, eligible: bool, setting: Option<&str>) -> Self {
        // Keep the same shortlist and companion guards on both sides of
        // completion. The dense vote already converges to the full score.
        let mode = if eligible && coverage > 0. {
            match setting {
                #[cfg(feature = "partial-bench")]
                Some("shortlist") => Mode::Continuous,
                Some("continuous" | "files") => Mode::Continuous,
                _ if coverage >= 1. => Mode::Legacy,
                Some("stable") => Mode::Stable,
                Some("balanced") => Mode::Balanced,
                #[cfg(feature = "partial-bench")]
                Some("calibrated") => Mode::Calibrated,
                #[cfg(feature = "partial-bench")]
                Some("fading") => Mode::Fading,
                _ => Mode::Legacy,
            }
        } else {
            Mode::Legacy
        };
        Self { coverage, mode }
    }

    #[cfg(feature = "partial-bench")]
    pub fn shortlist_enabled(&self) -> bool {
        self.mode == Mode::Continuous
            && std::env::var("MEMORA_PARTIAL_FUSION").as_deref() == Ok("shortlist")
    }

    pub fn disable(&mut self) {
        self.mode = Mode::Legacy;
    }

    pub fn coverage(&self) -> f32 {
        self.coverage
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

    fn lexical_protection(&self) -> bool {
        match self.mode {
            Mode::Balanced | Mode::Continuous => true,
            #[cfg(feature = "partial-bench")]
            Mode::Fading => true,
            _ => false,
        }
    }

    fn corroborated(c: &Candidate) -> bool {
        c.lexical.is_some() && c.passage.is_some() && c.anchor_rank.is_some()
    }

    // A cosine below the retrieval threshold also has no dense rank.
    // Check the actual symbol binding, never a file, module or body proxy.
    // This set is bounded by the definition and passage shortlists.
    pub fn pending_phrases(
        &self,
        db: &Connection,
        scores: &Scores,
        limit: usize,
    ) -> Result<HashSet<i64>> {
        if !matches!(self.mode, Mode::Balanced | Mode::Continuous) || self.coverage >= 1. {
            return Ok(HashSet::new());
        }
        // Bounded lookup: keep only the strongest corroborated candidates
        // so the SQL probe size is capped regardless of shortlist ties.
        let mut ranked = scores
            .iter()
            .filter_map(|(&id, c)| {
                (c.similarity.is_none()
                    && Self::corroborated(c)
                    && c.anchor_rank.is_some_and(|r| r <= limit))
                .then_some((c.anchor_rank.unwrap_or(usize::MAX), id))
            })
            .collect::<Vec<_>>();
        ranked.sort_unstable();
        ranked.truncate(limit.saturating_mul(4).max(1));
        let ids = ranked.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let mut stmt = db.prepare_cached(
            "SELECT j.value FROM json_each(?) j WHERE NOT EXISTS(
                 SELECT 1 FROM code_ref r JOIN code_vector v ON v.id=r.input
                 WHERE r.symbol=j.value AND v.vector IS NOT NULL)",
        )?;
        Ok(stmt
            .query_map([serde_json::to_string(&ids)?], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // The phrase channel comprises a lexical vote and a local semantic
    // rerank. Until this candidate has a vector, retain its lexical rank
    // for both parts. Keep the original total weight of the channel.
    pub fn phrase_vote(&self, c: &Candidate, local: Option<usize>, pending: bool) -> f32 {
        let semantic = local.map_or(0., |rank| self.vote(0.45, rank));
        let Some(rank) = c.anchor_rank else {
            return semantic;
        };
        #[cfg(feature = "partial-bench")]
        if self.mode == Mode::Fading && Self::corroborated(c) {
            return semantic.max(0.45 * (1. - self.coverage) * super::recall::rr(rank));
        }
        if pending {
            0.45 * super::recall::rr(rank)
        } else {
            semantic
        }
    }

    pub fn retain_evidence(
        &self,
        ranked: &mut [(f32, i64)],
        guards: &mut Vec<i64>,
        dense: &HashMap<i64, usize>,
        pending: &HashSet<i64>,
        scores: &Scores,
        limit: usize,
    ) {
        if self.mode != Mode::Continuous || limit < 6 || ranked.len() <= limit {
            return;
        }
        // Keep a corroborated implementation close to the rest of its
        // file. Prefer exchanging it with a same-file test supported by
        // the same channels, even if the two vectors arrived out of order.
        let tail = limit.div_ceil(2)..limit;
        let corroborated = |id| {
            let c = &scores[&id];
            c.file.is_some() && Self::corroborated(c) && c.anchor_rank.is_some_and(|r| r <= limit)
        };
        for pos in limit..ranked.len().min(limit.saturating_mul(2)) {
            let id = ranked[pos].1;
            let c = &scores[&id];
            if c.test || !corroborated(id) {
                continue;
            }
            let test = tail.clone().rev().find(|&i| {
                let other = ranked[i].1;
                scores[&other].test && scores[&other].file == c.file && corroborated(other)
            });
            let slot = test.or_else(|| {
                if !pending.contains(&id)
                    || !ranked[..tail.start]
                        .iter()
                        .any(|&(_, key)| scores[&key].file == c.file)
                {
                    return None;
                }
                tail.clone().rev().find(|&i| {
                    let other = ranked[i].1;
                    dense.get(&other).is_some_and(|&r| r > limit) && !guards.contains(&other)
                })
            });
            if let Some(slot) = slot {
                ranked.swap(slot, pos);
                if !guards.contains(&id) {
                    guards.push(id);
                }
                return;
            }
        }

        // Module interleaving mixes direct and contextual neighbours. Within
        // that pool, keep one of the two strongest passage-backed neighbours
        // if it beats an unguarded semantic tail entry. Do not reorder the
        // head or change a candidate's score as the index approaches 100%.
        let mut leaders = ranked
            .iter()
            .take(limit.saturating_mul(8))
            .enumerate()
            .filter_map(|(pos, &(_, id))| {
                let c = &scores[&id];
                let rank = *dense.get(&id)?;
                (rank <= limit.saturating_mul(4)
                    && c.passage.is_some()
                    && c.file.is_some()
                    && !c.test)
                    .then_some((rank, pos, id))
            })
            .collect::<Vec<_>>();
        leaders.sort_unstable();
        for (rank, pos, id) in leaders.into_iter().take(2) {
            if pos < limit {
                continue;
            }
            if let Some(slot) = tail.clone().rev().find(|&i| {
                let other = ranked[i].1;
                dense.get(&other).is_some_and(|&r| r > limit.max(rank)) && !guards.contains(&other)
            }) {
                ranked.swap(slot, pos);
                ranked[limit..=pos].rotate_right(1);
                if !guards.contains(&id) {
                    guards.push(id);
                }
                break;
            }
        }
    }

    pub fn guards(
        &self,
        ranked: &[(f32, i64)],
        dense: &HashMap<i64, usize>,
        scores: &Scores,
        limit: usize,
    ) -> Vec<i64> {
        if (self.mode != Mode::Stable && !self.lexical_protection()) || limit < 6 {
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
                let lexical = self.lexical_protection()
                    && Self::corroborated(c)
                    && c.anchor_rank.is_some_and(|r| r <= limit);
                (c.file.is_some()
                    && !c.test
                    && (i < limit.div_ceil(2)
                        || rank <= 2
                        || (i < limit && (rank <= limit || lexical))))
                    .then_some(id)
            })
            .collect()
    }
}

// The two semantic leaders have first choice. A corroborated phrase from
// the original page can then reclaim one remaining slot. Never substitute
// for a lexical-only winner, a semantic page winner, or the fused head.
// File verification and snippet selection still run on the normal path.
pub(super) fn restore(
    ranked: &mut [(f32, i64)],
    guards: &[i64],
    dense: &HashMap<i64, usize>,
    pending: &HashSet<i64>,
    limit: usize,
) {
    if guards.is_empty() || ranked.len() <= limit {
        return;
    }
    let mut slots = (limit.div_ceil(2)..limit).rev();
    let leaders = guards
        .iter()
        .filter(|id| matches!(dense.get(id), Some(1 | 2)));
    let phrases = guards.iter().filter(|id| pending.contains(id));
    for &id in leaders.chain(phrases) {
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
        if pending.contains(&id) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Candidate;

    #[test]
    fn continuity_keeps_page_guards_at_completion_without_changing_scores() {
        let scores: Scores = (1..=8)
            .map(|id| {
                (
                    id,
                    Candidate {
                        file: Some(id),
                        ..Candidate::default()
                    },
                )
            })
            .collect();
        let ranked = (1..=8).map(|id| (1., id)).collect::<Vec<_>>();
        let dense = HashMap::from([(6, 5)]);
        let before = Fusion::configured(0.99, true, Some("continuous"));
        let full = Fusion::configured(1., true, Some("continuous"));
        let default = Fusion::configured(1., true, Some("balanced"));
        assert_eq!(full.vote(1.5, 5), default.vote(1.5, 5));
        assert_eq!(
            before.guards(&ranked, &dense, &scores, 6),
            full.guards(&ranked, &dense, &scores, 6)
        );
        assert!(full.guards(&ranked, &dense, &scores, 6).contains(&6));
        for disabled in [
            default,
            Fusion::configured(1., false, Some("continuous")),
            Fusion::configured(0., true, Some("continuous")),
        ] {
            assert!(disabled.guards(&ranked, &dense, &scores, 6).is_empty());
        }
    }

    #[test]
    fn continuity_exchanges_only_a_weaker_tail_entry_for_a_passage_neighbour() {
        let policy = Fusion {
            coverage: 1.,
            mode: Mode::Continuous,
        };
        let mut ranked = (1..=14).map(|id| (1., id)).collect::<Vec<_>>();
        let mut scores: Scores = (1..=14)
            .map(|id| {
                (
                    id,
                    Candidate {
                        file: Some(id),
                        ..Candidate::default()
                    },
                )
            })
            .collect();
        for id in [1, 10, 11, 12] {
            scores.get_mut(&id).unwrap().passage = Some(80);
        }
        scores.get_mut(&10).unwrap().test = true;
        let dense = HashMap::from([
            (1, 2),
            (5, 90),
            (6, 50),
            (7, 11),
            (8, 55),
            (10, 3),
            (11, 14),
            (12, 16),
        ]);
        let mut guards = vec![1, 8];
        policy.retain_evidence(
            &mut ranked,
            &mut guards,
            &dense,
            &HashSet::new(),
            &scores,
            8,
        );
        assert_eq!(guards, [1, 8, 11]);
        assert_eq!(
            ranked.iter().map(|x| x.1).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 11, 7, 8, 6, 9, 10, 12, 13, 14]
        );
    }

    #[test]
    fn source_can_replace_a_corroborated_same_file_test_across_vector_arrivals() {
        let policy = Fusion {
            coverage: 0.3,
            mode: Mode::Continuous,
        };
        let mut ranked = (1..=10).map(|id| (1., id)).collect::<Vec<_>>();
        let mut scores: Scores = (1..=10)
            .map(|id| {
                (
                    id,
                    Candidate {
                        file: Some(if id == 9 { 6 } else { id }),
                        test: id == 6 || id == 8,
                        lexical: Some(8),
                        passage: Some(4),
                        anchor_rank: Some(5),
                        ..Candidate::default()
                    },
                )
            })
            .collect();
        let mut guards = vec![9];
        let dense = HashMap::from([(6, 1), (9, 17)]);
        scores.get_mut(&6).unwrap().passage = None;
        policy.retain_evidence(
            &mut ranked,
            &mut guards,
            &dense,
            &HashSet::new(),
            &scores,
            8,
        );
        assert_eq!(ranked[8].1, 9);
        scores.get_mut(&6).unwrap().passage = Some(4);
        policy.retain_evidence(
            &mut ranked,
            &mut guards,
            &dense,
            &HashSet::new(),
            &scores,
            8,
        );
        assert_eq!(
            ranked.iter().map(|x| x.1).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 9, 7, 8, 6, 10]
        );
    }

    #[test]
    fn a_pending_phrase_requires_a_file_in_the_head_to_claim_a_weak_slot() {
        let policy = Fusion {
            coverage: 0.3,
            mode: Mode::Continuous,
        };
        let mut ranked = (1..=10).map(|id| (1., id)).collect::<Vec<_>>();
        let mut scores: Scores = (1..=10)
            .map(|id| {
                (
                    id,
                    Candidate {
                        file: Some(id),
                        lexical: Some(8),
                        passage: Some(4),
                        anchor_rank: Some(5),
                        ..Candidate::default()
                    },
                )
            })
            .collect();
        let pending = HashSet::from([9]);
        let mut guards = vec![7];
        let dense = HashMap::from([(6, 50), (7, 51), (8, 4)]);
        policy.retain_evidence(&mut ranked, &mut guards, &dense, &pending, &scores, 8);
        assert_eq!(ranked[8].1, 9);
        scores.get_mut(&9).unwrap().file = Some(1);
        policy.retain_evidence(&mut ranked, &mut guards, &dense, &pending, &scores, 8);
        assert_eq!(ranked[5].1, 9);
        assert_eq!(guards, [7, 9]);
    }

    #[test]
    fn only_pending_corroborated_phrases_borrow_the_missing_vote() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_ref(symbol, input);
             CREATE TABLE code_vector(id, vector);
             INSERT INTO code_ref VALUES (1, 11), (2,12), (3,12), (4,11);
             INSERT INTO code_vector VALUES(11,NULL), (12,X'01');",
        )?;
        let ready = || Candidate {
            lexical: Some(8),
            passage: Some(9),
            anchor_rank: Some(4),
            file: Some(1),
            ..Candidate::default()
        };
        let mut scores: Scores = (1..=7).map(|id| (id, ready())).collect();
        // 2 and 3 share a vector. A low cosine leaves both out of the
        // dense ranking, but does not make them eligible for compensation.
        scores.get_mut(&4).unwrap().passage = None;
        scores.get_mut(&5).unwrap().anchor_rank = None;
        scores.get_mut(&6).unwrap().lexical = None;
        scores.insert(
            8,
            Candidate {
                anchor_rank: Some(13),
                ..ready()
            },
        );
        let mut policy = Fusion {
            coverage: 0.2,
            mode: Mode::Balanced,
        };
        assert_eq!(
            policy.pending_phrases(&db, &scores, 12)?,
            HashSet::from([1, 7])
        );
        let initial = policy.phrase_vote(&scores[&1], None, true);
        assert!(initial > 0.);
        policy.coverage = 0.8;
        assert_eq!(policy.phrase_vote(&scores[&1], None, true), initial);
        db.execute("UPDATE code_vector SET vector=X'02' WHERE id=11", [])?;
        assert_eq!(
            policy.pending_phrases(&db, &scores, 12)?,
            HashSet::from([7])
        );
        assert_eq!(
            policy.phrase_vote(&scores[&1], Some(2), false),
            policy.vote(0.45, 2)
        );
        policy.disable();
        assert!(policy.pending_phrases(&db, &scores, 12)?.is_empty());
        Ok(())
    }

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
        restore(&mut ranked, &[9], &dense, &HashSet::new(), 8);
        assert_eq!(before, ranked);
    }

    #[test]
    fn an_unfilled_phrase_can_recover_one_tail_slot_after_semantic_leaders() {
        let mut ranked: Vec<_> = (1..=12).map(|id| (1., id)).collect();
        let dense = HashMap::from([(5, 15), (6, 14), (7, 12), (8, 11), (11, 1)]);
        let pending = HashSet::from([9, 10, 12]);
        restore(&mut ranked, &[9, 10, 11], &dense, &pending, 8);
        // Slot 8 goes to the semantic leader, slot 7 to the first guarded
        // phrase. The unguarded entry cannot displace a page winner.
        assert_eq!(
            ranked.iter().take(8).map(|x| x.1).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 9, 11]
        );
    }

    #[test]
    fn at_most_two_rescues_keep_the_head_and_do_not_duplicate_a_symbol() {
        let mut ranked: Vec<_> = (1..=20).map(|i| (1., i)).collect();
        let before = ranked.clone();
        let dense = HashMap::from([(6, 9), (7, 10), (8, 16), (10, 1), (11, 2), (12, 3)]);
        restore(&mut ranked, &[8, 10, 11, 12], &dense, &HashSet::new(), 8);
        assert_eq!(&ranked[..5], &before[..5]);
        assert_eq!(ranked[7], before[7]);
        assert!(ranked[..8].contains(&before[9]) && ranked[..8].contains(&before[10]));
        ranked.sort_by_key(|&(_, id)| id);
        assert_eq!(ranked, before);
    }
}
