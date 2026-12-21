//! Incremental candidate selection against the persistent LSH bucket indexes.
//! An exact candidate count, capped at MAX_CANDIDATES, is carried by the
//! trusted relation certificate. A capped snapshot requires the full linker.
use super::{
    BANDS, MAX_BUCKET_MEMBERS, MAX_CANDIDATES, Sketch,
    index::{self, BucketKey},
    score,
};
use crate::IndexTimer;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap, HashSet};

type SymbolId = i64;
type Pair = (SymbolId, SymbolId);

pub(crate) struct NearDelta {
    /// Every pair whose presence, score or clone-family membership can differ.
    pub(crate) pairs: Vec<(SymbolId, SymbolId, Option<f64>)>,
    pub(crate) candidate_count: usize,
}

#[derive(Clone, Copy)]
struct Eligibility {
    old: bool,
    new: bool,
}

type Replaced<'a> = HashMap<SymbolId, Option<&'a Sketch>>;

fn collect_affected(
    members: &[SymbolId],
    eligibility_changed: bool,
    replaced: &Replaced<'_>,
    affected: &mut HashSet<Pair>,
) {
    if members.len() > MAX_BUCKET_MEMBERS {
        return;
    }
    if eligibility_changed {
        for (i, &left) in members.iter().enumerate() {
            for &right in &members[i + 1..] {
                affected.insert((left.min(right), left.max(right)));
            }
        }
    } else {
        for &left in members.iter().filter(|id| replaced.contains_key(id)) {
            for &right in members {
                if left != right {
                    affected.insert((left.min(right), left.max(right)));
                }
            }
        }
    }
}

fn has_candidate(
    db: &Connection,
    project: &str,
    left: Option<&Sketch>,
    right: Option<&Sketch>,
    old: bool,
    eligibility: &mut HashMap<BucketKey, Eligibility>,
) -> Result<bool> {
    let (Some(left), Some(right)) = (left, right) else {
        return Ok(false);
    };
    for band in 0..BANDS {
        if left.0[band] != right.0[band] {
            continue;
        }
        let key = index::key(left, band);
        let eligible = match eligibility.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                // This bucket was untouched, so its eligibility is the same
                // in both snapshots. Read at most 65 members and memoize it.
                let members = index::members(db, project, key, MAX_BUCKET_MEMBERS + 1)?;
                let allowed = members.len() <= MAX_BUCKET_MEMBERS;
                *entry.insert(Eligibility {
                    old: allowed,
                    new: allowed,
                })
            }
        };
        let allowed = if old { eligible.old } else { eligible.new };
        if allowed {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The expression indexes already reflect the new symbol rows. Reconstruct
/// only touched old buckets from the previous sketches captured before rebind.
/// Then compare candidate witnesses for the affected pair union to advance
/// the exact distinct-candidate count.
pub(crate) fn near_delta(
    db: &Connection,
    project: &str,
    previous_count: usize,
    replaced: &Replaced<'_>,
) -> Result<Option<NearDelta>> {
    let mut timer = IndexTimer::start();
    let replaced_ids = replaced.keys().copied().collect::<BTreeSet<_>>();
    let mut current = index::read_sketches(db, project, &replaced_ids)?;
    if replaced.values().all(Option::is_none) && current.is_empty() {
        return Ok(Some(NearDelta {
            pairs: Vec::new(),
            candidate_count: previous_count,
        }));
    }
    if previous_count >= MAX_CANDIDATES {
        return Ok(None);
    }
    index::ensure_indexes(db)?;
    let mut old_groups = HashMap::<BucketKey, Vec<SymbolId>>::new();
    for (&id, old) in replaced {
        for band in 0..BANDS {
            if let Some(sketch) = old {
                old_groups
                    .entry(index::key(sketch, band))
                    .or_default()
                    .push(id);
            }
            if let Some(sketch) = current.get(&id) {
                old_groups.entry(index::key(sketch, band)).or_default();
            }
        }
    }
    let mut eligibility = HashMap::new();
    let mut affected = HashSet::new();
    // If the bounded current result is truncated, even removing every changed
    // member leaves more than MAX_BUCKET_MEMBERS in the old bucket. Otherwise
    // it contains all members needed for the eligibility transition.
    let limit = MAX_BUCKET_MEMBERS + replaced.len() + 1;
    for (key, mut old_members) in old_groups {
        let new_members = index::members(db, project, key, limit)?;
        old_members.extend(
            new_members
                .iter()
                .copied()
                .filter(|id| !replaced.contains_key(id)),
        );
        let old = old_members.len() <= MAX_BUCKET_MEMBERS;
        let new = new_members.len() <= MAX_BUCKET_MEMBERS;
        collect_affected(&old_members, old != new, replaced, &mut affected);
        collect_affected(&new_members, old != new, replaced, &mut affected);
        eligibility.insert(key, Eligibility { old, new });
        if affected.len() >= MAX_CANDIDATES {
            return Ok(None);
        }
    }
    timer.record(
        "relations.clone_lsh_buckets",
        "touched",
        eligibility.len(),
        0,
    );
    let other_ids = affected
        .iter()
        .flat_map(|(left, right)| [*left, *right])
        .filter(|id| !replaced.contains_key(id))
        .collect::<BTreeSet<_>>();
    current.extend(index::read_sketches(db, project, &other_ids)?);
    timer.record("relations.clone_lsh_sketches", "affected", current.len(), 0);

    let old_sketch = |id| {
        replaced
            .get(&id)
            .copied()
            .unwrap_or_else(|| current.get(&id))
    };
    let mut count = previous_count as i64;
    let mut pairs = affected.into_iter().collect::<Vec<_>>();
    pairs.sort_unstable();
    let mut results = Vec::with_capacity(pairs.len());
    let touched = eligibility.len();
    for (left, right) in pairs {
        let old = has_candidate(
            db,
            project,
            old_sketch(left),
            old_sketch(right),
            true,
            &mut eligibility,
        )?;
        let a = current.get(&left);
        let b = current.get(&right);
        let new = has_candidate(db, project, a, b, false, &mut eligibility)?;
        count += i64::from(new) - i64::from(old);
        let similarity = if new {
            a.zip(b).and_then(|(a, b)| score(a, b))
        } else {
            None
        };
        results.push((left, right, similarity));
    }
    timer.record(
        "relations.clone_lsh_witnesses",
        "untouched",
        eligibility.len() - touched,
        0,
    );
    if !(0..MAX_CANDIDATES as i64).contains(&count) {
        return Ok(None);
    }
    Ok(Some(NearDelta {
        pairs: results,
        candidate_count: count as usize,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::similarity::{ROWS, candidate_pairs, pairs};
    use rusqlite::params;
    use std::collections::BTreeMap;

    fn sketch(value: u64) -> Sketch {
        Sketch([[value; ROWS]; BANDS])
    }

    fn full(inputs: &BTreeMap<i64, Sketch>) -> (usize, BTreeMap<Pair, f64>) {
        let ids: Vec<_> = inputs.keys().copied().collect();
        let sketches: Vec<_> = inputs.values().cloned().collect();
        let (count, pairs) = pairs(&sketches);
        (
            count,
            pairs
                .map(|(a, b, score)| ((ids[a], ids[b]), score))
                .collect(),
        )
    }

    fn indexed(inputs: &BTreeMap<i64, Sketch>) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY, project TEXT);
             CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,file INTEGER,similarity_sketch BLOB);
             INSERT INTO code_file VALUES(1,'test'),(2,'other');",
        )
        .unwrap();
        let mut insert = db
            .prepare("INSERT INTO code_symbol VALUES(?1,1,?2)")
            .unwrap();
        for (&id, sketch) in inputs {
            insert.execute(params![id, sketch.encode()]).unwrap();
        }
        drop(insert);
        index::ensure_indexes(&db).unwrap();
        db
    }

    fn apply(db: &Connection, new: &BTreeMap<i64, Sketch>, changed: &[i64]) {
        for id in changed {
            db.execute("DELETE FROM code_symbol WHERE id=?", [id])
                .unwrap();
            if let Some(sketch) = new.get(id) {
                db.execute(
                    "INSERT INTO code_symbol VALUES(?1,1,?2)",
                    params![id, sketch.encode()],
                )
                .unwrap();
            }
        }
    }

    fn check(
        old: &BTreeMap<i64, Sketch>,
        new: &BTreeMap<i64, Sketch>,
        changed: &[i64],
    ) -> NearDelta {
        let db = indexed(old);
        check_update(&db, old, new, changed)
    }

    fn check_update(
        db: &Connection,
        old: &BTreeMap<i64, Sketch>,
        new: &BTreeMap<i64, Sketch>,
        changed: &[i64],
    ) -> NearDelta {
        let (previous_count, mut expected) = full(old);
        apply(db, new, changed);
        let replaced = changed.iter().map(|&id| (id, old.get(&id))).collect();
        let delta = near_delta(db, "test", previous_count, &replaced)
            .unwrap()
            .expect("bounded candidate set");
        for &(a, b, score) in &delta.pairs {
            expected.remove(&(a, b));
            if let Some(score) = score {
                expected.insert((a, b), score);
            }
        }
        let (current_count, current) = full(new);
        assert_eq!(delta.candidate_count, current_count);
        assert_eq!(expected, current);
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
    fn saturation_keeps_alternate_witnesses_and_repairs_missing_index() {
        let mut old = (1..=MAX_BUCKET_MEMBERS as i64)
            .map(|id| {
                let mut value = sketch(id as u64);
                value.0[0] = [0; ROWS];
                (id, value)
            })
            .collect::<BTreeMap<_, _>>();
        old.insert(2, old[&1].clone());
        let db = indexed(&old);
        // Identical bucket keys belonging to another project must not count
        // toward this project's saturation or exhaust its bounded lookup.
        for id in 1000..1100 {
            db.execute(
                "INSERT INTO code_symbol VALUES(?1,2,?2)",
                params![id, old[&1].encode()],
            )
            .unwrap();
        }
        let extra = MAX_BUCKET_MEMBERS as i64 + 1;
        let mut saturated = old.clone();
        let mut value = sketch(extra as u64);
        value.0[0] = [0; ROWS];
        saturated.insert(extra, value);

        let delta = check_update(&db, &old, &saturated, &[extra]);
        assert_eq!(delta.candidate_count, 1);
        assert!(delta.pairs.contains(&(1, 2, Some(1.0))));

        // Dropping an optional SQLite index cannot invalidate the source
        // proof. The next delta recreates it from the current symbol rows.
        db.execute_batch("DROP INDEX code_lsh_v1_band_0").unwrap();
        let reverse = check_update(&db, &saturated, &old, &[extra]);
        assert_eq!(
            reverse.candidate_count,
            MAX_BUCKET_MEMBERS * (MAX_BUCKET_MEMBERS - 1) / 2
        );
        assert!(
            db.prepare(
                "SELECT 1 FROM sqlite_master WHERE type='index' AND name='code_lsh_v1_band_0'"
            )
            .unwrap()
            .exists([])
            .unwrap()
        );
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
        let db = indexed(&before);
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
            check_update(&db, &before, &after, &changed);
            before = after;
        }
    }

    #[test]
    fn deduplicated_candidate_count_and_capped_sets_fall_back() {
        let mut old = BTreeMap::new();
        // 8 groups of 64 identical sketches: over 200k bucket occurrences,
        // but only 16,128 distinct candidate pairs.
        for id in 0..512 {
            old.insert(id, sketch((id / 64) as u64));
        }
        let mut new = old.clone();
        new.insert(0, sketch(100));
        let delta = check(&old, &new, &[0]);
        assert_eq!(delta.candidate_count, 16_128 - 63);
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
        let count = candidate_pairs(&current.values().cloned().collect::<Vec<_>>()).len();
        assert_eq!(count, MAX_CANDIDATES);
        let db = indexed(&current);
        let old = HashMap::from([(0, current.get(&0))]);
        assert!(near_delta(&db, "test", count, &old).unwrap().is_none());
    }

    #[test]
    fn new_snapshot_crossing_global_cap_requires_full_selection() {
        let mut old = (0..99 * 64)
            .map(|id| (id, sketch((id / 64) as u64)))
            .collect::<BTreeMap<_, _>>();
        for id in 99 * 64..99 * 64 + 29 {
            old.insert(id, sketch(99));
        }
        let previous_count = 99 * (64 * 63 / 2) + (29 * 28 / 2);
        assert_eq!(
            candidate_pairs(&old.values().cloned().collect::<Vec<_>>()).len(),
            previous_count
        );
        let extra = 99 * 64 + 29;
        let mut new = old.clone();
        new.insert(extra, sketch(99));
        let db = indexed(&old);
        apply(&db, &new, &[extra]);
        let replaced = HashMap::from([(extra, None)]);
        assert!(
            near_delta(&db, "test", previous_count, &replaced)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            candidate_pairs(&new.values().cloned().collect::<Vec<_>>()).len(),
            MAX_CANDIDATES
        );
    }

    #[test]
    fn bounded_saturated_bucket_reads_preserve_transitions() {
        let old = (1..=150)
            .map(|id| (id, sketch(1)))
            .collect::<BTreeMap<_, _>>();
        let mut new = old.clone();
        new.insert(1, sketch(2));
        assert!(check(&old, &new, &[1]).pairs.is_empty());
        let changed = (65..=150).collect::<Vec<_>>();
        for id in &changed {
            new.remove(id);
        }
        let delta = check(
            &old,
            &new,
            &(1..=150)
                .filter(|id| *id == 1 || *id > 64)
                .collect::<Vec<_>>(),
        );
        assert_eq!(delta.candidate_count, 63 * 62 / 2);
    }
}
