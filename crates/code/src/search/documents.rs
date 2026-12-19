//! A separate lexical index keeps prose out of code BM25 statistics and
//! vector queues. Only quote a live, verified source line, never FTS text.
use super::{CodeIndex, Hit, Verified, han, literal, terms, verified_source};
use anyhow::Result;
use rusqlite::params;
use std::path::Path;

impl CodeIndex<'_> {
    pub(super) fn add_documents(
        &self,
        task: &str,
        limit: usize,
        verified: &mut Verified,
        hits: &mut Vec<Hit>,
    ) -> Result<()> {
        let key = task.trim_matches('"');
        let normalized = terms(key);
        let words = normalized.split_whitespace().take(13).collect::<Vec<_>>();
        if words.is_empty()
            || words.len() > 12
            || memora_storage::sensitive(task)
            || !self
                .db
                .prepare_cached("SELECT 1 FROM sqlite_master WHERE name='code_text'")?
                .exists([])?
        {
            return Ok(());
        }
        // terms() emits a singleton only at the start of a Han run. Keep
        // bigrams so the same phrase also matches inside a longer sentence.
        let phrase = words
            .iter()
            .enumerate()
            .filter(|(i, w)| {
                !(w.chars().count() == 1
                    && w.starts_with(han)
                    && words.get(i + 1).is_some_and(|next| next.starts_with(**w)))
            })
            .map(|(_, w)| *w)
            .collect::<Vec<_>>()
            .join(" ");
        let phrase = format!("\"{phrase}\"");
        let root = Path::new(self.project);
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,f.digest FROM code_text CROSS JOIN code_file f ON f.id=code_text.rowid
             WHERE code_text MATCH ? AND f.project=? ORDER BY bm25(code_text,4,1),f.path LIMIT 8",
        )?;
        let mut rows = stmt.query(params![phrase, self.project])?;
        let mut docs = vec![];
        let lower = key.to_lowercase();
        while let Some(row) = rows.next()? {
            let path = row.get_ref(0)?.as_str()?;
            let digest: String = row.get(1)?;
            let Some(src) = verified_source(verified, root, path, digest)? else {
                continue;
            };
            let named = path.to_lowercase().contains(&lower);
            for (i, line) in src.lines().enumerate() {
                if line.trim().is_empty() || memora_storage::sensitive(line) {
                    continue;
                }
                let offset = if named {
                    0
                } else if let Some(pos) = line.to_lowercase().find(&lower) {
                    // Lowercasing can change the byte count. Keep a valid boundary.
                    line.floor_char_boundary(pos.min(line.len()))
                } else {
                    continue;
                };
                let start = line[..offset]
                    .char_indices()
                    .rev()
                    .nth(100)
                    .map_or(0, |(n, _)| n);
                docs.push(literal::line_hit(
                    path,
                    key,
                    i + 1,
                    line[start..].chars().take(400).collect(),
                ));
                break;
            }
            if docs.len() >= limit.min(3) {
                break;
            }
        }
        let explicit = task.starts_with('"')
            || crate::tree::text_file(Path::new(key))
            || key.contains(char::is_whitespace);
        let at = if explicit
            || hits.is_empty()
            || hits[0].lexical_rank.is_none() && hits[0].similarity.is_none()
        {
            0
        } else {
            1
        };
        hits.splice(at..at, docs);
        hits.truncate(limit);
        Ok(())
    }
}
