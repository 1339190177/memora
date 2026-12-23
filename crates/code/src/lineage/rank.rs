//! Rank only visible first-parent changes. Document frequency is measured
//! per commit, so touching more files never multiplies a term's vote.
use super::Lineage;
use crate::search::{history_keys, terms, upper_class};
use std::collections::{BTreeSet, HashMap};

struct Evidence {
    commit: Lineage,
    matched: BTreeSet<String>,
    files: Vec<BTreeSet<String>>,
}

impl Lineage {
    /// Combine coverage of the request with independently separated model
    /// scores. Preserve Git order on ties and leave packing to the caller.
    pub fn ranked(commits: Vec<Self>, query: &str, paths: &[String]) -> Vec<Self> {
        if commits.is_empty() {
            return vec![];
        }
        let keys = history_keys(query);
        let matching = |s: &str| {
            terms(s)
                .split_whitespace()
                .filter(|w| keys.contains(*w))
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        };
        let n = commits.len() as f64;
        let mut frequency = HashMap::new();
        let mut candidates = Vec::new();
        for commit in commits {
            let mut matched = matching(&format!("{} {}", commit.subject, commit.rationale));
            let files = commit
                .files
                .iter()
                .map(|file| {
                    // The first field is a structural edit kind, not source text.
                    let mut words = matching(&file.path);
                    for change in &file.changes {
                        if let Some((_, names)) = change.split_once(' ') {
                            words.extend(matching(names));
                        }
                    }
                    matched.extend(words.iter().cloned());
                    words
                })
                .collect();
            for term in &matched {
                *frequency.entry(term.clone()).or_insert(0usize) += 1;
            }
            candidates.push(Evidence {
                commit,
                matched,
                files,
            });
        }
        let coverage = |words: &BTreeSet<String>| -> f64 {
            words
                .iter()
                .map(|w| (n / frequency[w] as f64).ln_1p())
                .sum()
        };
        let scores = candidates
            .iter()
            .filter_map(|c| c.commit.similarity)
            .filter(|s| s.is_finite())
            .collect::<Vec<_>>();
        // A lone score has no comparison group. Unlike a resolved graph
        // edge, it cannot by itself establish a link to a requested change.
        let high = (scores.len() > 1).then(|| upper_class(scores.into_iter()));
        let mut hits = vec![];
        for Evidence {
            mut commit,
            matched,
            files,
        } in candidates
        {
            let mut entries = std::mem::take(&mut commit.files)
                .into_iter()
                .zip(files)
                .map(|(file, words)| (coverage(&words), paths.contains(&file.path), file))
                .collect::<Vec<_>>();
            entries.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
            let linked = entries.iter().any(|e| e.1);
            commit.files = entries.into_iter().map(|e| e.2).collect();
            let lexical = coverage(&matched);
            let semantic = commit
                .similarity
                .filter(|s| high.as_ref().is_some_and(|h| h.contains(Some(*s))));
            if lexical > 0. || linked || semantic.is_some() {
                hits.push((lexical, linked, semantic, commit));
            }
        }
        // Reciprocal rank fusion with the observed pool size as smoothing.
        // Equal observations share a rank, including ties in Git order.
        let scores = hits.iter().map(|h| (h.0, h.1, h.2)).collect::<Vec<_>>();
        let score = |lexical: f64, linked: bool, semantic: Option<f32>| {
            let mut total = 0.;
            if lexical > 0. || linked {
                let ahead = scores
                    .iter()
                    .filter(|s| (s.0, s.1) > (lexical, linked))
                    .count();
                total += 1. / (n + (ahead + 1) as f64);
            }
            if semantic.is_some() {
                let ahead = scores.iter().filter(|s| s.2 > semantic).count();
                total += 1. / (n + (ahead + 1) as f64);
            }
            total
        };
        let mut ranked = hits
            .into_iter()
            .map(|(lexical, linked, semantic, commit)| {
                (score(lexical, linked, semantic), lexical, linked, commit)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then(b.1.total_cmp(&a.1))
                .then(b.2.cmp(&a.2))
        });
        ranked.into_iter().map(|h| h.3).collect()
    }
}
