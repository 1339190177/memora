//! One round of query feedback from the project's own module vocabulary.
use super::{CodeIndex, Scores};
use anyhow::Result;
use rusqlite::params;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Routes {
    affinity: HashMap<String, f32>,
    expansion: Vec<String>,
}

impl Routes {
    fn strength(&self, path: &str) -> f32 {
        let mut weight = 1.;
        let mut best = 0f32;
        for ancestor in std::path::Path::new(path).ancestors() {
            if let Some(s) = ancestor.to_str().and_then(|p| self.affinity.get(p)) {
                best = best.max(s * weight);
            }
            weight *= 0.55;
        }
        best
    }
}

impl CodeIndex<'_> {
    /// Alternate the closest definitions with definitions supported by their
    /// file. The direct winner goes first. This changes rank only, preserving
    /// the raw cosine used for confidence, thresholding and snippet selection.
    #[cfg(feature = "local-model")]
    pub(super) fn diversify_by_module(
        &self,
        query: &memora_model::Unit,
        dense: &mut Vec<(i64, f32)>,
        visible: &mut super::Verified,
    ) -> Result<()> {
        if dense.len() < 2 {
            return Ok(());
        }
        // Only score files represented in the dense shortlist. Look up
        // each file once, regardless of how many definitions it contributes.
        let mut stmt = self.db.prepare_cached(
            "SELECT s.id,s.file FROM json_each(?) j CROSS JOIN code_symbol s ON s.id=j.value",
        )?;
        let mut rows = stmt.query([serde_json::to_string(
            &dense.iter().map(|r| r.0).collect::<Vec<_>>(),
        )?])?;
        let mut owners = HashMap::<i64, i64>::new();
        let mut files = HashSet::<i64>::new();
        while let Some(row) = rows.next()? {
            let file = row.get(1)?;
            owners.insert(row.get(0)?, file);
            files.insert(file);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT f.id,v.vector,f.path FROM json_each(?) j
             CROSS JOIN code_file f ON f.id=j.value
             CROSS JOIN code_module m ON m.project=f.project AND m.path=f.path
             CROSS JOIN code_ref r ON r.module=m.id CROSS JOIN code_vector v ON v.id=r.input
             WHERE f.project=? AND v.vector IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![serde_json::to_string(&files)?, self.project])?;
        let mut prior = HashMap::<i64, f32>::new();
        while let Some(row) = rows.next()? {
            if visible.allowed.contains(row.get_ref(2)?.as_str()?)?
                && let Some(sim) = query.similarity(row.get_ref(1)?.as_blob()?)
            {
                prior.insert(row.get(0)?, sim);
            }
        }
        if prior.is_empty() {
            return Ok(());
        }
        let mut context = dense.clone();
        for (id, score) in &mut context {
            if let Some(file) = owners.get(id).and_then(|owner| prior.get(owner)) {
                *score = (*score + file) / 2.;
            }
        }
        context.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut seen = HashSet::with_capacity(dense.len());
        *dense = dense
            .drain(..)
            .zip(context)
            .flat_map(|(direct, contextual)| [direct, contextual])
            .filter(|(id, _)| seen.insert(*id))
            .collect();
        Ok(())
    }

    #[cfg(feature = "local-model")]
    pub(super) fn routes(
        &self,
        q: &memora_model::Unit,
        ranks: &HashMap<i64, usize>,
        verified: &mut super::Verified,
    ) -> Result<Routes> {
        use crate::modules::meaningful;
        use std::{collections::BTreeMap, path::Path};
        let mut modules = Vec::new();
        let mut df = HashMap::<String, usize>::new();
        let mut stmt = self.db.prepare(if self.automatic()? {
            "SELECT m.path,m.summary,coalesce(v.vector,CASE WHEN m.model=?2 THEN m.vector END)
             FROM code_module m LEFT JOIN code_ref r ON r.module=m.id
             LEFT JOIN code_vector v ON v.id=r.input WHERE m.project=?1
             AND (v.vector IS NOT NULL OR m.model=?2) ORDER BY m.path"
        } else {
            "SELECT path,summary,vector FROM code_module WHERE project=? AND model=? ORDER BY path"
        })?;
        let mut rows = stmt.query(params![self.project, memora_model::MODEL])?;
        while let Some(row) = rows.next()? {
            if let Some(s) = q.similarity(row.get_ref(2)?.as_blob()?) {
                let summary: String = row.get(1)?;
                for word in summary.split_whitespace() {
                    *df.entry(word.into()).or_default() += 1;
                }
                if s >= 0.3 {
                    modules.push((s, row.get::<_, String>(0)?, summary));
                }
            }
        }
        modules.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut routes = Routes::default();
        if modules.is_empty() {
            return Ok(routes);
        }
        let mut votes = BTreeMap::<String, f32>::new();
        for (i, (_, path, summary)) in modules.iter().take(128).enumerate() {
            let strength = 24. / (24. + i as f32);
            routes.affinity.insert(path.clone(), strength);
            if i < 12 {
                for word in summary.split_whitespace().take(12) {
                    *votes.entry(word.into()).or_default() += strength;
                }
            }
        }
        // Require corroboration in live definitions. A directory can be broad,
        // and the index can include files that have changed since refresh.
        let mut seeds = ranks.iter().filter(|&(_, r)| *r <= 24).collect::<Vec<_>>();
        seeds.sort_by_key(|(_, rank)| **rank);
        let mut source = self.db.prepare(
            "SELECT f.path,f.digest,p.name,p.actions,p.topics FROM code_purpose p
             JOIN code_symbol s ON s.id=p.rowid JOIN code_file f ON f.id=s.file
             WHERE p.rowid=? AND f.project=?",
        )?;
        let mut support = BTreeMap::<String, (f32, usize)>::new();
        for (&id, &rank) in seeds {
            let mut rows = source.query(params![id, self.project])?;
            let Some(row) = rows.next()? else { continue };
            let path = row.get_ref(0)?.as_str()?;
            if !super::verify(verified, Path::new(self.project), path, row.get(1)?)? {
                continue;
            }
            let weight = (1. + routes.strength(path)) * 12. / (11. + rank as f32);
            let mut seen = HashSet::new();
            for (col, scale) in [(2, 3.), (3, 1.5), (4, 1.)] {
                for word in row
                    .get_ref(col)?
                    .as_str()?
                    .split_whitespace()
                    .filter(|w| meaningful(w))
                {
                    if seen.insert(word) {
                        let (score, n) = support.entry(word.into()).or_default();
                        *score += scale * weight;
                        *n += 1;
                    }
                }
            }
        }
        let mut terms = Vec::new();
        for (word, (score, n)) in support {
            let evidence = votes.get(&word).copied().unwrap_or_default();
            if !word.starts_with("0x") && n >= 2 && (evidence > 0. || n >= 4) {
                let freq = df.get(&word).copied().unwrap_or_default() as f32;
                let specificity = (1. + freq).powf(-0.24);
                terms.push(((score + evidence) * specificity, word));
            }
        }
        terms.sort_by(|a, b| b.0.total_cmp(&a.0));
        routes.expansion = terms.into_iter().take(6).map(|(_, w)| w).collect();
        Ok(routes)
    }

    pub(super) fn purposes(
        &self,
        query: &str,
        routes: &Routes,
        ranks: &HashMap<i64, usize>,
        scores: &mut Scores,
    ) -> Result<()> {
        let mut stmt = self.db.prepare(
            "SELECT s.id FROM code_purpose JOIN code_symbol s ON s.id=code_purpose.rowid
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_purpose MATCH ?
             ORDER BY bm25(code_purpose,2,1.5,1),s.id LIMIT 120",
        )?;
        let mut pool = ranks
            .iter()
            .filter_map(|(&id, &rank)| (rank <= 160).then_some(id))
            .collect::<BTreeSet<_>>();
        let expanded = routes
            .expansion
            .iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        for (q, weight) in [(query, 0.35), (expanded.as_str(), 0.18)] {
            if q.is_empty() {
                continue;
            }
            let mut rows = stmt.query(params![self.project, q])?;
            let mut rank = 0.;
            while let Some(r) = rows.next()? {
                let id = r.get(0)?;
                pool.insert(id);
                scores.entry(id).or_default().purpose += weight * 12. / (12. + rank);
                rank += 1.;
            }
        }
        if routes.affinity.is_empty() {
            return Ok(());
        }
        // Reward multiple independent clues in a single definition. Include
        // semantic neighbours even if their words have low global BM25 ranks.
        let original = query
            .split(" OR ")
            .map(|w| w.trim_matches('"'))
            .filter(|w| crate::modules::meaningful(w))
            .collect::<HashSet<_>>();
        let mut stmt = self.db.prepare(
            "SELECT s.id,f.path,p.name,p.actions,p.topics,s.name FROM code_symbol s
             JOIN code_file f ON f.id=s.file JOIN code_purpose p ON p.rowid=s.id
             WHERE s.id IN (SELECT value FROM json_each(?)) AND f.project=?",
        )?;
        let mut rows = stmt.query(params![serde_json::to_string(&pool)?, self.project])?;
        while let Some(r) = rows.next()? {
            let id = r.get::<_, i64>(0)?;
            let strength = routes.strength(r.get_ref(1)?.as_str()?);
            let mut matches = HashSet::new();
            let mut coverage = 0f32;
            let mut direct = 0usize;
            let name = r.get_ref(5)?.as_str()?.to_ascii_lowercase();
            let named = routes.expansion.contains(&name);
            for (col, weight) in [(2, 1.3), (3, 1.), (4, 1.)] {
                for word in r.get_ref(col)?.as_str()?.split_whitespace() {
                    let value = if original.contains(word) {
                        1.
                    } else if routes.expansion.iter().any(|t| t == word) {
                        0.65
                    } else {
                        continue;
                    };
                    if matches.insert(word) {
                        coverage += weight * value;
                        direct += usize::from(original.contains(word));
                    }
                }
            }
            let c = scores.get_mut(&id).unwrap();
            let confidence = ranks.get(&id).map_or(0., |&i| 50. / (50. + i as f32));
            // Direct terms carry more weight than inferred synonyms. Common
            // bigrams in prose comments can match by chance without code evidence.
            let corroborated = direct >= 2 && confidence > 0.;
            let support = (coverage - 1.).clamp(0., 4.);
            c.purpose += support * (0.25 + 0.45 * confidence + 0.35 * strength);
            if corroborated {
                c.purpose += 1.2;
            }
            if matches.len() >= 2 && c.literal > 0 && confidence > 0. {
                c.purpose += 0.65;
            }
            if named && matches.len() >= 2 {
                c.purpose += 1.1 * confidence;
            }
        }
        Ok(())
    }

    pub(super) fn synopsis(&self, id: i64) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let mut stmt = self.db.prepare_cached(
            "SELECT name,actions,topics,
                (SELECT prefix FROM code_chunk WHERE symbol=?1 ORDER BY first_line,id LIMIT 1)
                FROM code_purpose WHERE rowid=?1",
        )?;
        Ok(stmt
            .query_row([id], |r| {
                let mut text = r
                    .get::<_, String>(0)?
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                // Keep adjacent documentation distinct from the source preview.
                let doc = r.get::<_, Option<String>>(3)?.unwrap_or_default();
                let doc = doc.split_whitespace().collect::<Vec<_>>().join(" ");
                if !doc.is_empty() {
                    text.push_str(" | ");
                    text.extend(doc.chars().take(160));
                }
                for (col, label) in [(1, "call terms"), (2, "topics")] {
                    let words = r
                        .get_ref(col)?
                        .as_str()?
                        .split_whitespace()
                        .take(8)
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !words.is_empty() {
                        text.push_str(&format!(" | {label}: {words}"));
                    }
                }
                Ok(text)
            })
            .optional()?
            .filter(|s| !memora_storage::sensitive(s)))
    }
}
