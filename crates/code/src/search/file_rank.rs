//! Pool independent file evidence within the returned window.
//! Preserve every symbol and the relative order inside each file.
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

// Treat the original file order as a prior. A file with k independent
// signals can overtake a weaker file only when the extra support outweighs
// the rank difference. Move first hits only and preserve ties.
fn promote<T>(page: &mut [T], files: impl Iterator<Item = (usize, usize)>) {
    let mut representatives: Vec<_> = files
        .enumerate()
        .map(|(i, (slot, support))| (slot, (1. + support as f64) / (i + 1) as f64))
        .collect();
    // Insert later representatives from left to right. Inserting an earlier
    // item never changes the slot of a representative still to be processed.
    for i in 1..representatives.len() {
        let (slot, score) = representatives[i];
        let target = representatives[..i].partition_point(|&(_, s)| s >= score);
        if target == i {
            continue;
        }
        let start = representatives[target].0;
        page[start..=slot].rotate_right(1);
        representatives[target..=i].rotate_right(1);
        representatives[target].0 = start;
        for (pos, _) in &mut representatives[target + 1..=i] {
            *pos += 1;
        }
    }
}

pub(super) fn rank(task: &str, hits: &mut [Hit]) {
    if hits.len() < 2 {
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
    drop(indices);
    let support = files
        .iter()
        .map(|f| (f.first, f.strength()))
        .collect::<Vec<_>>();
    promote(hits, support.into_iter());
}

// Test whether distinct retrieval channels can corroborate a file even
// when no single symbol collected all the votes. Scores are never mutated.
#[cfg(feature = "partial-bench")]
pub(super) fn shortlist(
    ranked: &mut [(f32, i64)],
    scores: &super::Scores,
    dense: &HashMap<i64, usize>,
    limit: usize,
) {
    let width = limit.min(ranked.len());
    if width < 2 || ranked[..width].iter().any(|&(_, id)| scores[&id].exact) {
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
    // A single channel already contributes to the base ranking.
    let positions = files
        .into_iter()
        .take_while(|(pos, _)| *pos < width)
        .map(|(pos, file)| (pos, support[&file].count_ones().saturating_sub(1) as usize));
    promote(&mut ranked[..width], positions);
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
        let original = ranked.clone();
        shortlist(&mut ranked, &scores, &HashMap::new(), 6);
        assert_eq!(ranked, original);
        scores.get_mut(&4).unwrap().exact = true;
        shortlist(&mut ranked, &scores, &HashMap::new(), 7);
        assert_eq!(ranked, original);
        scores.get_mut(&4).unwrap().exact = false;
        shortlist(&mut ranked, &scores, &HashMap::new(), 7);
        assert_eq!(&ranked[..3], &original[..3]);
        assert_eq!(ranked[3].1, 6);
        assert_eq!(ranked[7], original[7]);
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
        assert_eq!(order(&hits), [0, 1, 2, 5, 3, 6, 7, 4, 8]);
        hits = page();
        hits[5].snippet = "onSave".into();
        hits[6].snippet = "onSave onSave".into();
        hits[8].snippet = "onDelete".into();
        rank(task, &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 6, 5, 3, 4, 7, 8]);
    }

    #[test]
    fn require_both_qualified_terms_and_leave_ties_in_order() {
        let mut hits = page();
        hits[6].location.name = "Thing::label".into();
        hits[7].location.name = "ns::Panel::label".into();
        rank("Where is the label drawn?", &mut hits);
        assert_eq!(order(&hits), (0..9).collect::<Vec<_>>());
        rank("Where is the panel label drawn?", &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 7, 4, 5, 6, 8]);
    }

    #[test]
    fn short_pages_retain_each_symbol_and_preserve_ties() {
        for size in 2..=32 {
            let mut page: Vec<_> = (0..size).collect();
            promote(&mut page, (0..size).map(|i| (i, i)));
            assert!(page.iter().copied().eq(0..size));
            promote(
                &mut page,
                (0..size).map(|i| (i, if i + 1 == size { size } else { 0 })),
            );
            assert_eq!(page[0], size - 1);
            assert!(page[1..].iter().copied().eq(0..size - 1));
        }
    }

    #[test]
    fn mixed_script_keeps_case_sensitive_code_tokens() {
        let mut hits = page();
        hits[6].snippet = "loading".into();
        hits[7].snippet = "State::Loading".into();
        rank("何时进入Loading状态", &mut hits);
        assert_eq!(order(&hits), [0, 1, 2, 3, 7, 4, 5, 6, 8]);
    }
}
