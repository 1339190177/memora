//! File-level reciprocal rank fusion. Each file votes once in each branch.
//! Keep the initial winner and preserve original symbol order for other slots.
use super::{CodeIndex, Hit, Results, digest, read, visible};
use anyhow::{Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

fn files<'a>(original: &'a [Hit], translated: &'a [Hit]) -> Vec<&'a str> {
    let mut scores = HashMap::<&str, f64>::new();
    let mut paths = Vec::new();
    for (list, weight) in [(original, 1.), (translated, 0.75)] {
        let mut seen = HashSet::new();
        for hit in list {
            let path = hit.location.path.as_str();
            if !seen.insert(path) {
                continue;
            }
            let score = scores.entry(path).or_insert_with(|| {
                paths.push(path);
                0.
            });
            *score += weight / (5. + seen.len() as f64);
        }
    }
    // A late reply cannot move the result the user has already opened.
    let pinned = usize::from(!original.is_empty());
    paths[pinned..].sort_by(|a, b| scores[b].total_cmp(&scores[a]));
    paths
}

impl CodeIndex<'_> {
    pub fn bilingual(
        &self,
        mut original: Results,
        translated: Results,
        limit: usize,
    ) -> Result<Results> {
        ensure!(
            !original.literal_only && !translated.literal_only,
            "index unavailable"
        );
        // A second HTTP request may arrive after an edit or ignore change.
        let allowed = visible(self.project)?.into_iter().collect::<HashSet<_>>();
        for (path, hash) in original.checked.iter().chain(&translated.checked) {
            if let Some(hash) = hash {
                ensure!(
                    allowed.contains(path)
                        && read(Path::new(self.project), path)?
                            .is_some_and(|s| digest(&s) == *hash),
                    "source changed during expansion"
                );
            }
        }
        let paths = files(&original.hits, &translated.hits)
            .into_iter()
            .take(5)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut pool = original.hits;
        pool.extend(translated.hits);
        let mut hits = Vec::new();
        for path in paths {
            if let Some(pos) = pool.iter().position(|h| h.location.path == path) {
                hits.push(pool.remove(pos))
            }
        }
        hits.extend(pool);
        let mut seen = HashSet::new();
        hits.retain(|hit| {
            seen.insert((
                hit.location.path.clone(),
                hit.location.name.clone(),
                hit.location.start,
            ))
        });
        hits.truncate(limit);
        // Subsequent decisions must recheck files from BOTH retrieval passes.
        for (path, hash) in translated.checked {
            if let Some(previous) = original.checked.insert(path, hash.clone()) {
                ensure!(previous == hash, "source changed during expansion");
            }
        }
        original.hits = hits;
        original.stale.extend(translated.stale);
        original.stale.sort();
        original.stale.dedup();
        Ok(original)
    }
}
