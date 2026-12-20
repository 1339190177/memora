//! One graph hop from the model-selected seeds. The model cannot name a path.
use super::{
    CodeIndex, Expansion, Hit, Location, Results, Verified, digest, read, verify, visible,
};
use anyhow::{Result, ensure};
use rusqlite::params;
use std::{collections::HashSet, path::Path};

fn key(loc: &Location) -> (&str, &str, usize) {
    (&loc.path, &loc.name, loc.start)
}

impl CodeIndex<'_> {
    pub fn recheck_results(&self, results: &Results) -> Result<()> {
        let allowed: HashSet<_> = visible(self.project)?.into_iter().collect();
        for (path, hash) in &results.checked {
            if let Some(hash) = hash {
                ensure!(
                    allowed.contains(path)
                        && read(Path::new(self.project), path)?
                            .is_some_and(|s| digest(&s) == *hash),
                    "source changed during reranking"
                );
            }
        }
        Ok(())
    }

    pub fn frontier(
        &self,
        results: &mut Results,
        seeds: &[usize],
        limit: usize,
    ) -> Result<Vec<Hit>> {
        let mut seen: HashSet<_> = results.hits.iter().map(|h| key(&h.location)).collect();
        let mut edges = vec![];
        for &i in seeds {
            let Some(seed) = results.hits.get(i) else {
                continue;
            };
            for (direction, locations) in [("callee", &seed.callees), ("caller", &seed.callers)] {
                for (rank, loc) in locations.iter().enumerate() {
                    edges.push((rank, seed, loc, direction));
                }
            }
        }
        // Round robin across directions and seeds, so one hub cannot fill the pool.
        edges.sort_by_key(|edge| edge.0);
        let mut verified = Verified::new(visible(self.project)?);
        let mut query = self.db.prepare(
            "SELECT s.id,f.digest,s.calls,c.first_line,c.last_line,c.body
             FROM code_file f JOIN code_symbol s ON s.file=f.id
             JOIN code_chunk c ON c.symbol=s.id
             WHERE f.project=?1 AND f.path=?2 AND s.qualified=?3 AND s.first_line=?4
             ORDER BY (?5 BETWEEN c.first_line AND c.last_line) DESC,c.id LIMIT 1",
        )?;
        let mut hits = vec![];
        for (_, seed, loc, direction) in edges {
            if hits.len() >= limit {
                break;
            }
            if !seen.insert(key(loc)) {
                continue;
            }
            let focus = if direction == "caller" {
                loc.call_line
            } else {
                None
            };
            let mut rows = query.query(params![
                self.project,
                loc.path,
                loc.name,
                loc.start as i64,
                focus.map(|n| n as i64)
            ])?;
            let Some(row) = rows.next()? else { continue };
            let hash: String = row.get(1)?;
            ensure!(
                results.checked.get(&loc.path).and_then(Option::as_ref) == Some(&hash)
                    && verify(&mut verified, Path::new(self.project), &loc.path, hash)?,
                "graph changed during reranking"
            );
            let id = row.get(0)?;
            let mut callers = vec![];
            let mut callees = vec![];
            for link in self.neighbors(
                id,
                &mut verified,
                &super::Scores::new(),
                super::Intent::General,
            )? {
                let (other, incoming) = (link.loc, link.incoming);
                if incoming {
                    callers.push(other);
                } else {
                    callees.push(other);
                }
            }
            let mut location = loc.clone();
            let Some(call_line) = location.call_line.take() else {
                continue;
            };
            let (Some(resolution), Some(confidence)) =
                (location.resolution.take(), location.confidence.take())
            else {
                continue;
            };
            hits.push(Hit {
                implementation_basis: None,
                location,
                purpose: if self.modules {
                    self.synopsis(id)?
                } else {
                    None
                },
                snippet: row.get(5)?,
                opening_lines: vec![],
                snippet_start: row.get::<_, i64>(3)? as usize,
                snippet_end: row.get::<_, i64>(4)? as usize,
                calls: serde_json::from_str(&row.get::<_, String>(2)?)?,
                callers,
                callees,
                expanded_from: Some(Expansion {
                    path: seed.location.path.clone(),
                    name: seed.location.name.clone(),
                    call_line,
                    resolution,
                    confidence,
                    direction,
                }),
                imported_from: None,
                identifier: None,
                lexical_rank: None,
                similarity: None,
                references: vec![],
            });
        }
        for (path, hash) in verified.checked {
            if let Some(original) = results.checked.get(&path) {
                ensure!(original == &hash, "source changed during expansion");
            } else {
                results.checked.insert(path, hash);
            }
        }
        Ok(hits)
    }
}
