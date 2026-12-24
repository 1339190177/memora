//! Follow a resolved import between a local binding and its definition.
//! A type annotation or callback reference need not be a call.
use super::{CodeIndex, Dependency, Scores, verify};
use anyhow::Result;
use rusqlite::params;
use std::path::Path;

pub(super) fn mentions(body: &str, binding: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    body.match_indices(binding).any(|(i, _)| {
        !body[..i].chars().next_back().is_some_and(ident)
            && !body[i + binding.len()..].chars().next().is_some_and(ident)
    })
}

impl CodeIndex<'_> {
    pub(super) fn expand_importers(
        &self,
        seed: i64,
        target: &str,
        score: f32,
        scores: &mut Scores,
        verified: &mut super::Verified,
    ) -> Result<()> {
        // An ambiguous binding or wildcard cannot attribute a use to this
        // definition. Do not traverse re-exports or general file neighbours.
        let mut imports = self.db.prepare_cached(
            "SELECT i.file,f.path,f.digest,i.line,i.local,i.original,s.name
             FROM code_symbol s JOIN code_import i ON i.target=s.file AND i.original IN (s.name,'*')
             JOIN code_file f ON f.id=i.file
             WHERE s.id=(SELECT ?) AND f.project=(SELECT ?) AND i.local!='*'
               AND NOT EXISTS (SELECT 1 FROM code_import j WHERE j.file=i.file AND j.local=i.local
                  AND (j.target IS NOT i.target OR j.original!=i.original))
             ORDER BY f.path,i.line,i.local LIMIT 16",
        )?;
        let mut uses = self.db.prepare_cached(
            "SELECT s.id,c.id,c.body FROM code_symbol s JOIN code_chunk c ON c.symbol=s.id
             WHERE s.file=? AND instr(c.body,?)>0 ORDER BY s.id,c.first_line LIMIT 32",
        )?;
        let mut rows = imports.query(params![seed, self.project])?;
        let mut matches = Vec::new();
        while let Some(r) = rows.next()? {
            let source = r.get_ref(1)?.as_str()?;
            let local = r.get_ref(4)?.as_str()?;
            // Only qualify explicit namespace imports. A bare wildcard
            // never grants a match to every symbol in the target file.
            let qualified;
            let binding = if r.get_ref(5)?.as_str()? == "*" {
                let separator = if source.ends_with(".rs") { "::" } else { "." };
                qualified = format!("{local}{separator}{}", r.get_ref(6)?.as_str()?);
                &qualified
            } else {
                local
            };
            let mut chunks = uses.query(params![r.get::<_, i64>(0)?, binding])?;
            while let Some(chunk) = chunks.next()? {
                let id = chunk.get::<_, i64>(0)?;
                if matches.iter().any(|&(other, _, _)| other == id)
                    || !mentions(chunk.get_ref(2)?.as_str()?, binding)
                {
                    continue;
                }
                if !verify(verified, Path::new(self.project), source, r.get(2)?)? {
                    break;
                }
                matches.push((
                    id,
                    chunk.get::<_, i64>(1)?,
                    Dependency {
                        source: source.into(),
                        local: local.into(),
                        target: target.into(),
                        line: r.get::<_, i64>(3)? as usize,
                        original: r.get(5)?,
                    },
                ));
                if matches.len() == 8 {
                    break;
                }
            }
            if matches.len() == 8 {
                break;
            }
        }

        let scale = 0.22 * score.min(4.) / (matches.len().max(1) as f32).sqrt();
        for (id, chunk, edge) in matches {
            let c = scores.entry(id).or_default();
            if !c.exact && scale > c.link_score {
                c.link_score = scale;
                c.via = None;
                c.imported_from = Some(edge);
                c.lexical_chunk.get_or_insert(chunk);
            }
        }
        Ok(())
    }

    /// The forward direction complements expand_importers. Only transfer
    /// support across a resolved binding used by a strong seed. A single
    /// large seed file gets one vote, regardless of how many symbols match.
    pub(super) fn expand_dependencies(
        &self,
        task: &str,
        seeds: &[(f32, i64)],
        scores: &mut Scores,
        verified: &mut super::Verified,
    ) -> Result<()> {
        use std::collections::HashSet;
        if scores.values().any(|c| c.named) {
            return Ok(());
        }
        // Bound work by seed files, bindings and chunks, independent of machine load.
        // The binding cap is applied before the mentions filter, so keep it
        // generous (512) or late imports in large files are never seen; the
        // chunk cap (16) bounds mention checks for very large symbols.
        let normalized = super::terms(task);
        let words = normalized
            .split_whitespace()
            .filter(|w| w.len() >= 4)
            .collect::<HashSet<_>>();
        if words.is_empty() {
            return Ok(());
        }
        let mut seed = self.db.prepare_cached(
            "SELECT f.id,f.path,f.digest FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE s.id=? AND f.project=?",
        )?;
        let mut bindings = self.db.prepare_cached(
            "SELECT i.local,i.original,i.line,f.path,f.digest,f.id
             FROM code_import i CROSS JOIN code_file f ON f.id=i.target
             WHERE i.file=? AND f.project=? AND i.file!=i.target AND i.original!='*' AND i.local!='*'
               AND NOT EXISTS (SELECT 1 FROM code_import j WHERE j.file=i.file AND j.local=i.local
                     AND (j.target IS NOT i.target OR j.original!=i.original))
             ORDER BY i.line,i.local,i.original,i.target LIMIT 512")?;
        let mut defs = self.db.prepare_cached(
            "SELECT id FROM code_symbol WHERE file=? AND name=? AND qualified=name LIMIT 2",
        )?;
        let mut bodies = self.db.prepare_cached(
            "SELECT body FROM code_chunk WHERE symbol=? ORDER BY first_line,id LIMIT 16",
        )?;
        let mut seen = HashSet::new();
        let root = Path::new(self.project);
        for &(score, id) in seeds.iter().take(32) {
            if score < 0.3 || seen.len() == 6 {
                break;
            }
            let (file, source, hash): (i64, String, String) = seed
                .query_row(params![id, self.project], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            if !seen.insert(file) || !verify(verified, root, &source, hash)? {
                continue;
            }
            let chunks = bodies
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut rows = bindings.query(params![file, self.project])?;
            let mut links = Vec::new();
            while let Some(r) = rows.next()? {
                if links.len() == 8 {
                    break;
                }
                let local = r.get_ref(0)?.as_str()?;
                if !chunks.iter().any(|body| mentions(body, local)) {
                    continue;
                }
                let original = r.get_ref(1)?.as_str()?;
                let mut definitions = defs.query(params![r.get::<_, i64>(5)?, original])?;
                let Some(def) = definitions.next()? else {
                    continue;
                };
                let def = def.get::<_, i64>(0)?;
                if definitions.next()?.is_some() {
                    continue;
                }
                // Aliases of one definition share a single link slot so a
                // wider chunk window cannot crowd out a later distinct import.
                if links.iter().any(|(seen, _, _)| *seen == def) {
                    continue;
                }
                let related = [local, original].iter().any(|s| {
                    super::terms(s)
                        .split_whitespace()
                        .any(|w| words.contains(w))
                });
                if !related && scores.get(&def).is_none_or(|c| c.score < 0.3) {
                    continue;
                }
                let target = r.get_ref(3)?.as_str()?;
                if !verify(verified, root, target, r.get(4)?)? {
                    continue;
                }
                links.push((
                    def,
                    related,
                    Dependency {
                        source: source.clone(),
                        target: target.into(),
                        local: local.into(),
                        original: original.into(),
                        line: r.get::<_, i64>(2)? as usize,
                    },
                ));
            }
            let share = score.min(4.) / (links.len().max(1) as f32).sqrt();
            for (def, related, edge) in links {
                let c = scores.entry(def).or_default();
                // Keep the seed ahead of a dependency supported by it alone.
                let gain = (share * if related { 0.55 } else { 0.18 }).min(0.95 * score - c.score);
                if !c.exact && gain > c.link_score {
                    c.link_score = gain;
                    c.via = None;
                    c.imported_from = Some(edge);
                }
            }
        }
        Ok(())
    }
}
