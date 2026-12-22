//! Aggregate independent code clues across verified hits. Keep the first
//! four files and every symbol, contest only the last top-five position.
use super::{Hit, han, terms};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Evidence<'a> {
    first: usize,
    identifiers: HashSet<&'a str>,
    qualified: bool,
}

impl Evidence<'_> {
    fn strength(&self) -> usize {
        self.identifiers.len() + usize::from(self.qualified)
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
}

pub(super) fn rank(task: &str, hits: &mut [Hit]) {
    if hits.len() <= 5 {
        return;
    }
    let mixed = task.chars().any(han);
    let identifiers = words(task)
        .filter(|w| {
            w.len() >= 4
                && (w.contains('_')
                    || w.bytes()
                        .skip(usize::from(!mixed))
                        .any(|b| b.is_ascii_uppercase()))
        })
        .take(16)
        .collect::<HashSet<_>>();
    let normalized = terms(task);
    let query = normalized
        .split_whitespace()
        .filter(|w| w.len() >= 3)
        .collect::<HashSet<_>>();
    let mut indices = HashMap::new();
    let mut files = Vec::new();
    for (i, h) in hits.iter().enumerate() {
        let index = *indices.entry(&h.location.path).or_insert_with(|| {
            files.push(Evidence {
                first: i,
                ..Evidence::default()
            });
            files.len() - 1
        });
        let file = &mut files[index];
        // A field name on its own can be generic. Require the owner and
        // member to occur independently in the query.
        if let Some((owner, member)) = h.location.name.rsplit_once("::") {
            let owner = owner.rsplit("::").next().unwrap_or_default();
            file.qualified |= !owner.eq_ignore_ascii_case(member)
                && query.contains(owner.to_ascii_lowercase().as_str())
                && query.contains(member.to_ascii_lowercase().as_str());
        }
        if !identifiers.is_empty() {
            for token in words(&h.location.name).chain(words(&h.snippet)) {
                if let Some(key) = identifiers.get(token) {
                    file.identifiers.insert(*key);
                }
            }
        }
    }
    if files.len() <= 5 {
        return;
    }
    let incumbent = &files[4];
    let mut best = incumbent;
    for file in &files[5..] {
        if file.strength() > best.strength() {
            best = file;
        }
    }
    if best.first != incumbent.first {
        hits[incumbent.first..=best.first].rotate_right(1);
    }
}

// Test whether distinct retrieval channels can corroborate a file even
// when no single symbol collected all the votes. Scores are never mutated.
#[cfg(feature = "partial-bench")]
pub(super) fn shortlist(
    ranked: &mut [(f32, i64)],
    scores: &super::Scores,
    dense: &HashMap<i64, usize>,
    guards: &mut Vec<i64>,
    limit: usize,
) {
    if limit < 6 || ranked.len() <= 5 {
        return;
    }
    let mut support = HashMap::<i64, u8>::new();
    let mut files = Vec::new();
    for (pos, &(_, id)) in ranked.iter().take(limit.saturating_mul(2)).enumerate() {
        let c = &scores[&id];
        let Some(file) = c.file else { continue };
        if c.test {
            continue;
        }
        let votes = support.entry(file).or_insert_with(|| {
            files.push((pos, file));
            0
        });
        for (bit, rank) in [c.lexical, c.passage, c.anchor_rank, dense.get(&id).copied()]
            .into_iter()
            .enumerate()
        {
            if rank.is_some_and(|r| r <= limit) {
                *votes |= 1 << bit;
            }
        }
    }
    let Some(&(slot, incumbent)) = files.get(4) else {
        return;
    };
    if slot >= limit || scores[&ranked[slot].1].exact {
        return;
    }
    let mut best = slot;
    let mut strength = support[&incumbent].count_ones().max(1);
    for &(pos, file) in &files[5..] {
        let votes = support[&file].count_ones();
        if votes > strength {
            best = pos;
            strength = votes;
        }
    }
    if best == slot {
        return;
    }
    let winner = ranked[best].1;
    if best >= limit {
        // Replace only a repeated weak tail symbol. Preserve the number of
        // candidates and every protected or exact match.
        let Some(victim) = (slot.max(limit.div_ceil(2))..limit).rev().find(|&i| {
            let id = ranked[i].1;
            let c = &scores[&id];
            !c.exact
                && !guards.contains(&id)
                && dense.get(&id).is_none_or(|&r| r > limit)
                && c.file.is_some_and(|file| {
                    ranked[..i]
                        .iter()
                        .any(|&(_, key)| scores[&key].file == Some(file))
                })
        }) else {
            return;
        };
        ranked.swap(victim, best);
        ranked[slot..=victim].rotate_right(1);
        if !guards.contains(&winner) {
            guards.push(winner);
        }
    } else {
        ranked[slot..=best].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Location;

    #[cfg(feature = "partial-bench")]
    #[test]
    fn shortlist_pools_independent_channels_without_evicting_an_exact_match() {
        let mut scores = super::super::Scores::new();
        let mut ranked = Vec::new();
        for (i, file) in [1, 2, 3, 4, 5, 1, 6, 6].into_iter().enumerate() {
            let id = i as i64;
            scores.entry(id).or_default().file = Some(file);
            ranked.push((1., id));
        }
        scores.get_mut(&6).unwrap().lexical = Some(3);
        scores.get_mut(&7).unwrap().passage = Some(4);
        scores.get_mut(&5).unwrap().exact = true;
        let mut guards = Vec::new();
        let original = ranked.clone();
        shortlist(&mut ranked, &scores, &HashMap::new(), &mut guards, 6);
        assert_eq!(ranked, original);
        scores.get_mut(&5).unwrap().exact = false;
        shortlist(&mut ranked, &scores, &HashMap::new(), &mut guards, 6);
        assert_eq!(&ranked[..4], &original[..4]);
        assert_eq!(ranked[4].1, 6);
        assert_eq!(guards, [6]);
        let mut ids: Vec<_> = ranked.iter().map(|x| x.1).collect();
        ids.sort_unstable();
        assert_eq!(ids, (0..8).collect::<Vec<_>>());
    }

    fn page() -> Vec<Hit> {
        ["a", "a", "b", "c", "d", "e", "f", "g", "f"]
            .into_iter()
            .enumerate()
            .map(|(i, path)| Hit {
                location: Location {
                    path: path.into(),
                    name: "member".into(),
                    kind: "function".into(),
                    start: i,
                    end: i,
                    call_sites: vec![],
                    call_line: None,
                    resolution: None,
                    confidence: None,
                },
                purpose: None,
                snippet: String::new(),
                snippet_start: i,
                snippet_end: i,
                calls: vec![],
                callers: vec![],
                callees: vec![],
                expanded_from: None,
                imported_from: None,
                implementation_basis: None,
                identifier: None,
                lexical_rank: None,
                similarity: None,
                references: vec![],
                opening_lines: vec![],
            })
            .collect()
    }

    fn order(hits: &[Hit]) -> Vec<usize> {
        hits.iter().map(|h| h.location.start).collect()
    }

    #[test]
    fn pool_distinct_identifiers_by_file_and_retain_every_hit() {
        let mut hits = page();
        hits[5].snippet = "onSave".into();
        hits[6].snippet = "onSave onSave".into();
        hits[7].snippet = "onSave onDeleteExtra".into();
        let task = "Where are onSave and onDelete connected?";
        rank(task, &mut hits);
        assert_eq!(order(&hits), (0..9).collect::<Vec<_>>());
        hits[8].snippet = "onDelete".into();
        rank(task, &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 4, 6, 5, 7, 8]);
        rank(task, &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 4, 6, 5, 7, 8]);
    }

    #[test]
    fn require_both_qualified_terms_and_leave_ties_in_order() {
        let mut hits = page();
        hits[6].location.name = "Thing::label".into();
        hits[7].location.name = "ns::Panel::label".into();
        rank("Where is the label drawn?", &mut hits);
        assert_eq!(order(&hits), (0..9).collect::<Vec<_>>());
        rank("Where is the panel label drawn?", &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 4, 7, 5, 6, 8]);
    }

    #[test]
    fn mixed_script_keeps_case_sensitive_code_tokens() {
        let mut hits = page();
        hits[6].snippet = "loading".into();
        hits[7].snippet = "State::Loading".into();
        rank("何时进入Loading状态", &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 4, 7, 5, 6, 8]);
    }
}
