//! A quoted FTS5 trigram phrase requires successive offsets. Verify it in
//! the raw identifier or body before giving a bounded boost. Avoid turning
//! a natural-language request into dozens of independent substring votes.
use super::{CodeIndex, Scores};
use anyhow::Result;
use rusqlite::params;

impl CodeIndex<'_> {
    pub(super) fn substrings(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let quoted = task.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
        let key = quoted.unwrap_or(task);
        if key.len() > 192
            || key.chars().take(3).count() < 3
            || key.contains('\0')
            || (quoted.is_none() && key.contains(char::is_whitespace))
            || scores.values().any(|c| c.exact)
            || !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_names3')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(());
        }
        let phrase = format!("\"{}\"", key.replace('"', "\"\""));
        let args = params![phrase, key, self.project];
        let mut names = self.db.prepare(&format!(
            "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s ON {}=+g.rowid
            CROSS JOIN code_file f ON f.id=s.file
            WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
            AND f.project=?3 ORDER BY length(s.qualified),s.id LIMIT 96",
            self.fts_keys()?.0
        ))?;
        let mut rows = names.query(args)?;
        let mut count = 0;
        while let Some(r) = rows.next()? {
            let c = scores.entry(r.get(0)?).or_default();
            c.identifier = Some(r.get(1)?);
            c.identifier_score = 1.5 / (1. + count as f32 / 12.);
            count += 1;
        }
        // A partial identifier already has direct definition evidence.
        // Quoted input explicitly asks for raw text as well.
        if count > 0 && quoted.is_none() {
            return Ok(());
        }
        let key = key.as_bytes();
        if key.len() < 8 && quoted.is_none() {
            return Ok(());
        }
        let mut docs = self.db.prepare(
            "SELECT f.id,r.blob,p.postings FROM code_file f CROSS JOIN code_blob_ref r ON r.file=f.id
            LEFT JOIN code_positions p ON p.blob=r.blob WHERE f.project=? ORDER BY f.path",
        )?;
        let mut segments = if key.len() >= 8
            && self
                .db
                .prepare_cached("SELECT 1 FROM sqlite_master WHERE name='code_trigram_ref'")?
                .exists([])?
        {
            Some(self.db.prepare(
                "SELECT r.base,t.postings FROM code_trigram_ref r JOIN code_trigram t ON t.id=r.segment WHERE r.blob=?")?)
        } else {
            None
        };
        let mut passages=self.db.prepare("SELECT c.symbol,c.id,c.body FROM code_symbol s CROSS JOIN code_chunk c ON c.symbol=s.id
             WHERE s.file=? ORDER BY s.id,c.id")?;
        let mut files = docs.query([self.project])?;
        let mut count = 0;
        while let Some(file) = files.next()? {
            let short = key.len() < 8;
            let mut candidates = Default::default();
            if !short {
                if let Some(old) = file.get_ref(2)?.as_blob_or_null()? {
                    candidates = crate::trigram::legacy(old, key);
                } else if let Some(stmt) = segments.as_mut() {
                    let mut blocks = stmt.query([file.get::<_, i64>(1)?])?;
                    while let Some(row) = blocks.next()? {
                        crate::trigram::append(
                            &mut candidates,
                            row.get::<_, u32>(0)? as usize,
                            row.get_ref(1)?.as_blob()?,
                            key,
                        );
                    }
                }
            }
            if !short && candidates.is_empty() {
                continue;
            }
            let mut rows = passages.query([file.get::<_, i64>(0)?])?;
            let mut ordinal = 0;
            while let Some(row) = rows.next()? {
                let positions = candidates.get(&ordinal);
                ordinal += 1;
                if !short && positions.is_none() {
                    continue;
                }
                let body = row.get_ref(2)?.as_str()?.as_bytes();
                let verified = match positions {
                    Some(offsets) => offsets.iter().any(|&p| {
                        body.get(p..p + key.len())
                            .is_some_and(|b| b.eq_ignore_ascii_case(key))
                    }),
                    None => body.windows(key.len()).any(|b| b.eq_ignore_ascii_case(key)),
                };
                if verified {
                    let c = scores.entry(row.get(0)?).or_default();
                    if c.literal == 0 {
                        c.literal = 1;
                        c.lexical_chunk = Some(row.get(1)?);
                    }
                    count += 1;
                    if count == 128 {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}
