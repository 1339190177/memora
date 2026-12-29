//! Opt-in ablations for memora-benchmarks/eval/indexing/partial.py. No queries or labels live here.
use super::{CodeIndex, Results, Scores, Verified};
use anyhow::Result;
use std::{collections::HashMap, path::Path};

#[derive(Default, Clone, Copy)]
pub struct PartialBench {
    pub wide_lexical: bool,
    pub wide_graph: bool,
    pub direct: bool,
    pub layered: bool,
}

impl Results {
    /// Semantic rank after module interleaving, before fusion with lexical evidence.
    pub fn dense_rank(&self, id: i64) -> Option<usize> {
        self.dense_ranks.get(&id).copied()
    }

    /// After shortlist diversification and promotions, before hit verification.
    pub fn shortlist(&self) -> &[i64] {
        &self.ranked_symbols
    }

    /// Fused candidates before diversification, verification and result limits.
    pub fn candidates(&self) -> &[i64] {
        &self.scored_symbols
    }
}

impl CodeIndex<'_> {
    pub fn with_partial_bench(mut self, settings: PartialBench) -> Self {
        self.partial = settings;
        self.trace_ranks = true;
        self
    }

    // Retrieve from the entire module index independently of symbol votes.
    // Use the nearest directory as context. Route one vote per file to its
    // first definition, without pretending we know which function matched.
    pub(super) fn recall_modules(
        &self,
        query: &memora_model::Unit,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        let mut stmt = self.db.prepare_cached(
            "SELECT m.path, v.vector, (SELECT min(s.id) FROM code_symbol s WHERE s.file=f.id)
             FROM code_module m JOIN code_ref r ON r.module=m.id
             JOIN code_vector v ON v.id=r.input
             LEFT JOIN code_file f ON f.project=m.project AND f.path=m.path
             WHERE m.project=? AND v.vector IS NOT NULL",
        )?;
        let mut rows = stmt.query([self.project])?;
        let mut dirs = HashMap::new();
        let mut files = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let Some(sim) = query.similarity(row.get_ref(1)?.as_blob()?) else {
                continue;
            };
            if let Some(id) = row.get::<_, Option<i64>>(2)? {
                if verified.allowed.contains(&path)? {
                    files.push((id, path, sim));
                }
            } else {
                dirs.insert(path, sim);
            }
        }
        for (_, path, sim) in &mut files {
            if let Some(parent) = Path::new(path).parent().and_then(Path::to_str)
                && let Some(context) = dirs.get(parent)
            {
                *sim = (3. * *sim + context) / 4.;
            }
        }
        files.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        for (i, (id, _, _)) in files.into_iter().take(24).enumerate() {
            scores.entry(id).or_default().score += 0.75 * 10. / (10. + i as f32);
        }
        Ok(())
    }
}
