//! Optional two-stage retrieval. Keep stage one independent of past demand.
//! Only the workbench can encode source. Readers enqueue immutable references.
use super::{CodeIndex, Hit};
use anyhow::Result;
use memora_memory::embedding::Unit;
use rusqlite::params;
use std::{
    collections::HashSet,
    thread,
    time::{Duration, Instant},
};

const BUDGET: usize = 16;
const WAIT: Duration = Duration::from_millis(600);

fn slate<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut chosen = Vec::new();
    let mut rest = Vec::new();
    for (i, path) in paths.enumerate().take(48) {
        let fresh = seen.insert(path);
        if i < 8 || fresh {
            chosen.push(i);
        } else {
            rest.push(i);
        }
    }
    chosen.extend(rest);
    chosen.truncate(BUDGET);
    chosen
}

fn order(n: usize, mut body: Vec<(usize, f32)>) -> Vec<usize> {
    let rr = |i: usize| 10.0 / (10 + i) as f64;
    let mut scores: Vec<_> = (0..n).map(rr).collect();
    body.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (rank, (i, _)) in body.into_iter().enumerate() {
        scores[i] += rr(rank);
    }
    let mut indices: Vec<_> = (0..n).collect();
    indices.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    indices
}

impl CodeIndex<'_> {
    pub(super) fn refine_hits(
        &self,
        hits: &mut Vec<Hit>,
        refs: &[Option<i64>],
        q: &Unit,
    ) -> Result<()> {
        let mut timer = crate::IndexTimer::start();
        let picked = slate(hits.iter().map(|h| h.location.path.as_str()));
        // Do not bias the order in favour of candidates that were cheaper
        // to encode or already cached. A filtered input keeps the coarse order.
        let Some(ids) = picked.iter().map(|&i| refs[i]).collect::<Option<Vec<_>>>() else {
            return Ok(());
        };
        if ids.is_empty() {
            return Ok(());
        }
        let keys = serde_json::to_string(&ids)?;
        let mut stmt = self.db.prepare(
            "SELECT k.key,v.vector,r.wanted FROM json_each(?1) k
             CROSS JOIN code_ref r ON r.id=k.value
             CROSS JOIN code_vector v ON v.id=r.input
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?2) AND r.chunk IS NOT NULL",
        )?;
        let start = Instant::now();
        let mut submitted = false;
        loop {
            let mut body = Vec::new();
            let mut missing = Vec::new();
            let mut waiting = false;
            {
                let mut rows = stmt.query(params![keys, self.project])?;
                while let Some(r) = rows.next()? {
                    let pos = r.get::<_, i64>(0)? as usize;
                    if let Some(sim) = r
                        .get_ref(1)?
                        .as_blob_or_null()?
                        .and_then(|v| q.similarity(v))
                    {
                        body.push((picked[pos], sim));
                    } else if r.get::<_, bool>(2)? {
                        waiting = true;
                    } else {
                        missing.push(ids[pos]);
                    }
                }
            }
            if body.len() == ids.len() {
                body.sort_by_key(|(i, _)| picked.iter().position(|p| p == i));
                let mut old = hits.drain(..).map(Some).collect::<Vec<_>>();
                for i in order(old.len(), body) {
                    hits.push(old[i].take().unwrap());
                }
                timer.lap("stage2.rerank", ids.len());
                return Ok(());
            }
            if !submitted && !missing.is_empty() {
                self.request_bodies(&missing)?;
                timer.lap("stage2.request", missing.len());
                submitted = true;
            } else if !missing.is_empty() || !waiting || start.elapsed() >= WAIT {
                timer.lap("stage2.incomplete", body.len());
                return Ok(());
            }
            // No SQL cursor, transaction or inference lock across a poll.
            thread::sleep(Duration::from_millis(10).min(WAIT.saturating_sub(start.elapsed())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spread_and_budget_preserve_the_head_and_discover_new_files() {
        let paths =
            std::iter::repeat_n("first", 12).chain(["b", "c", "d", "e", "f", "g", "h", "i", "j"]);
        assert_eq!(
            slate(paths),
            [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]
        );
        assert_eq!(
            slate(std::iter::repeat_n("a", 18)),
            (0..16).collect::<Vec<_>>()
        );
    }
    #[test]
    fn a_strong_body_can_promote_a_result_from_outside_the_page() {
        let scores = (0..16).map(|i| (i, i as f32)).collect();
        assert!(order(48, scores)[..8].contains(&15));
    }
}
