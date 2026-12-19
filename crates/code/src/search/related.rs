//! Bounded file associations for natural-language searches. Never extend an
//! exact location request or let an inferred neighbour replace the winner.
use super::{CodeIndex, Scores, Verified, verify};
use anyhow::Result;
use rusqlite::params;
use std::path::Path;

fn sibling_paths(path: &str) -> Option<(&str, Vec<String>)> {
    for (declaration, extensions) in [
        (".d.ts", &[".js", ".jsx", ".ts", ".tsx"][..]),
        (".d.mts", &[".mjs", ".mts"][..]),
        (".d.cts", &[".cjs", ".cts"][..]),
    ] {
        let base = path
            .strip_suffix(declaration)
            .or_else(|| extensions.iter().find_map(|ext| path.strip_suffix(ext)));
        if let Some(base) = base {
            let mut paths = vec![format!("{base}{declaration}")];
            paths.extend(extensions.iter().map(|ext| format!("{base}{ext}")));
            return Some((base.rsplit('/').next()?, paths));
        }
    }
    None
}

// Move one representative into the result window. The caller still has
// to materialize and verify the symbol, its snippet and its references.
fn include(ranked: &mut Vec<(f32, i64)>, scores: &mut Scores, at: usize, file: i64, id: i64) {
    if let Some(i) = ranked.iter().position(|&(_, symbol)| symbol == id) {
        if i <= at {
            return;
        }
        ranked.remove(i);
    }
    let c = scores.entry(id).or_default();
    c.file = Some(file);
    ranked.insert(at.min(ranked.len()), (c.score, id));
}

impl CodeIndex<'_> {
    pub(super) fn pair_declaration(
        &self,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        let Some(&(_, seed)) = ranked.first() else {
            return Ok(());
        };
        let Some(file) = scores[&seed].file else {
            return Ok(());
        };
        let path: String = self.db.query_row(
            "SELECT path FROM code_file WHERE project=? AND id=?",
            params![self.project, file],
            |r| r.get(0),
        )?;
        // The first hit has already gone through diversify_shortlist.
        if !matches!(verified.checked.get(&path), Some(Some(_))) {
            return Ok(());
        }
        let Some((stem, paths)) = sibling_paths(&path) else {
            return Ok(());
        };
        // Accept exactly one implementation and one declaration. In particular,
        // a .js plus a .tsx without a declaration is not a pair.
        if !verified.allowed.contains(&paths[0])
            || paths[1..]
                .iter()
                .filter(|p| verified.allowed.contains(*p))
                .count()
                != 1
        {
            return Ok(());
        }
        let Some(other) = paths
            .iter()
            .find(|p| **p != path && verified.allowed.contains(*p))
        else {
            return Ok(());
        };
        let mut stmt = self.db.prepare_cached(
            "SELECT f.id,f.digest,s.id FROM code_file f JOIN code_symbol s ON s.file=f.id
             WHERE f.project=?1 AND f.path=?2
             ORDER BY (s.name=?3) DESC,(s.name=?3||'Props') DESC,
                      (s.kind IN ('interface','type','function')) DESC,s.first_line,s.id LIMIT 1",
        )?;
        let mut rows = stmt.query(params![self.project, other, stem])?;
        if let Some(row) = rows.next()?
            && verify(verified, Path::new(self.project), other, row.get(1)?)?
        {
            include(ranked, scores, 1, row.get(0)?, row.get(2)?);
        }
        Ok(())
    }
}
