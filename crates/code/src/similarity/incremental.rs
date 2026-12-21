//! Local clone candidate changes. A pair outside the global candidate limit
//! can enter when any earlier bucket changes, so a local result is valid only
//! when neither the old nor the new complete candidate set can reach the cap.
use super::{BANDS, MAX_BUCKET_MEMBERS, MAX_CANDIDATES, ROWS, Sketch, score};
use std::collections::{HashMap, HashSet};

type SymbolId = i64;
type Pair = (SymbolId, SymbolId);
type Band = [u64; ROWS];
type Buckets = HashMap<Band, Vec<SymbolId>>;

pub(crate) struct NearDelta {
    /// Every candidate pair whose presence, score or clone-family membership
    /// may have changed. Missing scores represent old-only or rejected pairs.
    pub(crate) pairs: Vec<(SymbolId, SymbolId, Option<f64>)>,
    pub(crate) cap_bounds: Option<(usize, usize)>,
}

struct BandDelta {
    current: Buckets,
    touched: HashSet<Band>,
}

fn eligible_count(members: &[SymbolId]) -> usize {
    if members.len() <= MAX_BUCKET_MEMBERS {
        members.len() * members.len().saturating_sub(1) / 2
    } else {
        0
    }
}

fn ordered_pair(a: SymbolId, b: SymbolId) -> Pair {
    (a.min(b), a.max(b))
}

/// Add the old or new candidate pairs that can differ. If eligibility changes
/// at the bucket limit, even two unchanged members may gain or lose their
/// candidate witness. Otherwise only changed members can change it.
fn collect_affected(
    members: &[SymbolId],
    eligibility_changed: bool,
    replaced: &HashMap<SymbolId, Option<&Sketch>>,
    affected: &mut HashSet<Pair>,
) {
    if members.len() > MAX_BUCKET_MEMBERS {
        return;
    }
    if eligibility_changed {
        for (i, &left) in members.iter().enumerate() {
            for &right in &members[i + 1..] {
                affected.insert(ordered_pair(left, right));
            }
        }
    } else {
        for &left in members.iter().filter(|id| replaced.contains_key(id)) {
            for &right in members {
                if left != right {
                    affected.insert(ordered_pair(left, right));
                }
            }
        }
    }
}

/// Subtract duplicate pair occurrences witnessed in untouched, eligible
/// buckets. Every such duplicate exists in both snapshots. The remaining
/// totals are still upper bounds, even if we stop as soon as both are below
/// the cap. This avoids enumerating every candidate or scoring unrelated pairs.
fn prove_uncapped(bands: &[BandDelta], old: &mut usize, new: &mut usize) -> bool {
    if (*old).max(*new) < MAX_CANDIDATES {
        return true;
    }
    let mut witnessed = HashSet::new();
    for band in bands {
        for (key, members) in &band.current {
            if band.touched.contains(key) || members.len() > MAX_BUCKET_MEMBERS {
                continue;
            }
            for (i, &left) in members.iter().enumerate() {
                for &right in &members[i + 1..] {
                    if !witnessed.insert(ordered_pair(left, right)) {
                        *old -= 1;
                        *new -= 1;
                        if (*old).max(*new) < MAX_CANDIDATES {
                            return true;
                        }
                    }
                }
            }
            // If the shared subset alone reaches the cap, no local proof can
            // succeed; the full ordered candidate selection is required.
            if witnessed.len() >= MAX_CANDIDATES {
                return false;
            }
        }
    }
    false
}

/// Build bucket membership once from the current immutable sketches and
/// reconstruct only the previous buckets touched by replaced symbols. A
/// caller supplies previous values from before deletion, including absent
/// sketches; unchanged IDs retain their previous membership.
pub(crate) fn near_delta(
    current: &HashMap<SymbolId, &Sketch>,
    replaced: &HashMap<SymbolId, Option<&Sketch>>,
) -> Option<NearDelta> {
    if replaced
        .iter()
        .all(|(id, old)| old.is_none() && !current.contains_key(id))
    {
        // No replaced symbol has a sketch. No candidate or score can differ,
        // including when the previous project-wide candidate cap was active.
        return Some(NearDelta {
            pairs: Vec::new(),
            cap_bounds: None,
        });
    }

    let mut bands = Vec::with_capacity(BANDS);
    let mut affected = HashSet::new();
    let mut old_upper_bound = 0;
    let mut new_upper_bound = 0;
    for band in 0..BANDS {
        let mut buckets = Buckets::new();
        for (&id, sketch) in current {
            buckets.entry(sketch.0[band]).or_default().push(id);
        }
        let current_bound: usize = buckets
            .values()
            .map(|members| eligible_count(members))
            .sum();
        new_upper_bound += current_bound;
        old_upper_bound += current_bound;

        let mut old_groups = Buckets::new();
        for (&id, old) in replaced {
            if let Some(sketch) = old {
                old_groups.entry(sketch.0[band]).or_default().push(id);
            }
            if let Some(sketch) = current.get(&id) {
                old_groups.entry(sketch.0[band]).or_default();
            }
        }
        for (key, old_members) in &mut old_groups {
            let new_members = buckets.get(key).map(Vec::as_slice).unwrap_or_default();
            old_members.extend(
                new_members
                    .iter()
                    .copied()
                    .filter(|id| !replaced.contains_key(id)),
            );
            old_upper_bound -= eligible_count(new_members);
            old_upper_bound += eligible_count(old_members);
            let eligibility_changed = (old_members.len() <= MAX_BUCKET_MEMBERS)
                != (new_members.len() <= MAX_BUCKET_MEMBERS);
            collect_affected(old_members, eligibility_changed, replaced, &mut affected);
            collect_affected(new_members, eligibility_changed, replaced, &mut affected);
            if affected.len() >= MAX_CANDIDATES {
                return None;
            }
        }
        // Singleton and saturated buckets cannot witness a candidate pair.
        // Their sizes have already contributed to the old/new bounds.
        buckets.retain(|_, members| (2..=MAX_BUCKET_MEMBERS).contains(&members.len()));
        bands.push(BandDelta {
            current: buckets,
            touched: old_groups.into_keys().collect(),
        });
    }
    if !prove_uncapped(&bands, &mut old_upper_bound, &mut new_upper_bound) {
        return None;
    }

    let mut pairs: Vec<_> = affected.into_iter().collect();
    pairs.sort_unstable();
    let pairs = pairs
        .into_iter()
        .map(|(left, right)| {
            let similarity = current
                .get(&left)
                .zip(current.get(&right))
                .and_then(|(a, b)| {
                    let eligible = bands.iter().enumerate().any(|(band, index)| {
                        a.0[band] == b.0[band]
                            && index
                                .current
                                .get(&a.0[band])
                                .is_some_and(|members| members.len() <= MAX_BUCKET_MEMBERS)
                    });
                    if eligible { score(a, b) } else { None }
                });
            (left, right, similarity)
        })
        .collect();
    Some(NearDelta {
        pairs,
        cap_bounds: Some((old_upper_bound, new_upper_bound)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::similarity::pairs;
    use std::collections::BTreeMap;

    fn sketch(value: u64) -> Sketch {
        Sketch([[value; ROWS]; BANDS])
    }

    fn full(inputs: &BTreeMap<i64, Sketch>) -> BTreeMap<Pair, f64> {
        let ids: Vec<_> = inputs.keys().copied().collect();
        let sketches: Vec<_> = inputs.values().cloned().collect();
        pairs(&sketches)
            .map(|(a, b, score)| ((ids[a], ids[b]), score))
            .collect()
    }

    fn check(
        old: &BTreeMap<i64, Sketch>,
        new: &BTreeMap<i64, Sketch>,
        changed: &[i64],
    ) -> NearDelta {
        let mut expected = full(old);
        let current = new.iter().map(|(&id, s)| (id, s)).collect();
        let replaced = changed.iter().map(|&id| (id, old.get(&id))).collect();
        let delta = near_delta(&current, &replaced).expect("bounded candidate set");
        for &(a, b, score) in &delta.pairs {
            expected.remove(&(a, b));
            if let Some(score) = score {
                expected.insert((a, b), score);
            }
        }
        assert_eq!(expected, full(new));
        delta
    }

    #[test]
    fn limited_delta_matches_full_pairs_across_candidate_changes() {
        let old = BTreeMap::from([
            (1, sketch(1)),
            (2, sketch(1)),
            (3, sketch(2)),
            (4, sketch(2)),
            (5, sketch(3)),
        ]);
        let mut new = old.clone();
        new.insert(2, sketch(2));
        new.remove(&3);
        new.insert(6, sketch(3));
        let delta = check(&old, &new, &[2, 3, 6]);
        assert!(!delta.pairs.iter().any(|&(a, b, _)| (a, b) == (1, 4)));
    }

    #[test]
    fn bucket_threshold_transition_reconciles_unchanged_members() {
        let old = (1..=MAX_BUCKET_MEMBERS as i64)
            .map(|id| (id, sketch(1)))
            .collect::<BTreeMap<_, _>>();
        let mut saturated = old.clone();
        let extra = MAX_BUCKET_MEMBERS as i64 + 1;
        saturated.insert(extra, sketch(1));
        let delta = check(&old, &saturated, &[extra]);
        assert!(delta.pairs.contains(&(1, 2, None)));
        let delta = check(&saturated, &old, &[extra]);
        assert!(delta.pairs.contains(&(1, 2, Some(1.0))));
    }

    #[test]
    fn successive_mixed_band_edits_match_independent_full_selection() {
        let make = |id: i64, generation: u64| {
            let mut bands = [[0; ROWS]; BANDS];
            for (band, rows) in bands.iter_mut().enumerate() {
                let group = id as u64 % 3;
                let value = if (id as u64 + band as u64 + generation).is_multiple_of(7) {
                    group + 10 + generation
                } else {
                    group
                };
                *rows = [value; ROWS];
            }
            Sketch(bands)
        };
        let mut before = (0..180)
            .map(|id| (id, make(id, 0)))
            .collect::<BTreeMap<_, _>>();
        for generation in 1..=12 {
            let mut after = before.clone();
            let changed = [
                generation as i64,
                60 + generation as i64,
                120 + generation as i64,
            ];
            for id in changed {
                after.insert(id, make(id, generation));
            }
            check(&before, &after, &changed);
            before = after;
        }
    }

    #[test]
    fn duplicate_bucket_witnesses_prove_cap_and_capped_sets_fall_back() {
        let mut old = BTreeMap::new();
        // 8 groups of 64 identical sketches: over 200k bucket occurrences,
        // but only 16,128 distinct candidate pairs.
        for id in 0..512 {
            old.insert(id, sketch((id / 64) as u64));
        }
        let mut new = old.clone();
        new.insert(0, sketch(100));
        let delta = check(&old, &new, &[0]);
        let (old_bound, new_bound) = delta.cap_bounds.unwrap();
        assert!(old_bound < MAX_CANDIDATES && new_bound < MAX_CANDIDATES);
        // Distinct groupings per band with few repeated pair witnesses force
        // a full ordered candidate selection once the cap may be active.
        let current = (0..8192)
            .map(|id| {
                let mut values = [[0; ROWS]; BANDS];
                for (band, value) in values.iter_mut().enumerate() {
                    let group = (id as u64).rotate_left(band as u32)
                        ^ ((id as u64).wrapping_mul(0x9e3779b97f4a7c15 + 2 * band as u64) >> 32);
                    *value = [group % 192; ROWS];
                }
                (id, Sketch(values))
            })
            .collect::<BTreeMap<_, _>>();
        let old = HashMap::from([(0, current.get(&0))]);
        let borrowed = current.iter().map(|(&id, s)| (id, s)).collect();
        assert!(near_delta(&borrowed, &old).is_none());
    }
}
