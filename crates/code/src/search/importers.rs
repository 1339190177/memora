//! Follow a resolved import backwards to definitions using the local binding.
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
}
