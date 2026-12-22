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

// Module-level assignments can lie outside every indexed function. Return
// the verified text line itself, never a nearby, unrelated definition.
fn default_key(task: &str) -> Option<&str> {
    let title = task.trim_start().lines().next()?;
    let tokens = || title.split(|c: char| !c.is_alphanumeric() && c != '_');
    if !tokens().any(|w| w.eq_ignore_ascii_case("default") || w.eq_ignore_ascii_case("defaults"))
        && !title.contains("默认")
    {
        return None;
    }
    let mut keys = tokens().filter(|w| {
        (5..=80).contains(&w.len())
            && w.starts_with(|c: char| c.is_ascii_uppercase())
            && w.contains('_')
            && w.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    let key = keys.next()?;
    keys.all(|k| k == key).then_some(key)
}

impl CodeIndex<'_> {
    pub(super) fn default_assignment(
        &self,
        task: &str,
        verified: &mut Verified,
    ) -> Result<Option<Hit>> {
        let Some(key) = default_key(task) else {
            return Ok(None);
        };
        if memora_storage::sensitive(task) {
            return Ok(None);
        }
        let source = super::source::SourcePreference::new(task);
        // Prefer indexed definitions regardless of filename. For small
        // projects, also check top-level assignments outside parsed symbols.
        let mut paths = verified.allowed.matching(
            |p| crate::parse::supports(Path::new(p)) && source.weight(p) == 1.,
            9,
        )?;
        if paths.len() > 8 {
            let mut stmt = self.db.prepare_cached(
                "SELECT DISTINCT f.path FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE s.name=?1 AND f.project=?2 LIMIT 9",
            )?;
            paths = stmt
                .query_map(params![key, self.project], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if paths.len() > 8 {
                return Ok(None);
            }
            paths.retain(|path| source.weight(path) == 1.);
        }
        let mut lookup = self
            .db
            .prepare_cached("SELECT digest FROM code_file WHERE project=? AND path=?")?;
        let mut found = None;
        for path in paths {
            let mut rows = lookup.query(params![self.project, path])?;
            let Some(row) = rows.next()? else { continue };
            let Some(src) = verified_source(verified, Path::new(self.project), &path, row.get(0)?)?
            else {
                continue;
            };
            for (n, line) in src.lines().enumerate() {
                let Some(value) = line
                    .strip_prefix(key)
                    .and_then(|s| s.trim_start().strip_prefix('='))
                else {
                    continue;
                };
                if value.starts_with('=') || value.trim().is_empty() {
                    continue;
                }
                if found.is_some() || memora_storage::sensitive(line) {
                    return Ok(None);
                }
                found = Some(literal::line_hit(
                    &path,
                    key,
                    n + 1,
                    line.chars().take(400).collect(),
                ));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_visible_current_assignment_not_a_reference_or_comparison() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let task = "Change the default LOG_LEVEL";
        assert_eq!(default_key("Read LOG_LEVEL"), None);
        assert_eq!(default_key("default LOG_LEVEL and LOG_PATH"), None);
        let find = |paths: Vec<String>| index.default_assignment(task, &mut Verified::new(paths));
        for path in ["palette.py", "defaults.py"] {
            let src = "LOG_LEVEL == 2\nLOG_LEVEL_MAX = 3\nLOG_LEVEL = 1";
            std::fs::write(root.join(path), src)?;
            db.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![index.project, path, crate::digest(src)],
            )?;
        }
        assert!(find(vec![])?.is_none());
        assert!(find(vec!["palette.py".into(), "defaults.py".into()])?.is_none());
        assert_eq!(find(vec!["palette.py".into()])?.unwrap().location.start, 3);
        db.execute(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls)
             SELECT id,'LOG_LEVEL','LOG_LEVEL','constant',3,3,'','[]' FROM code_file WHERE path='palette.py'",
            [],
        )?;
        let mut paths = (0..10).map(|n| format!("file{n}.py")).collect::<Vec<_>>();
        assert!(find(paths.clone())?.is_none());
        paths.push("palette.py".into());
        assert_eq!(find(paths.clone())?.unwrap().location.start, 3);
        std::fs::write(root.join("palette.py"), "LOG_LEVEL = 2")?;
        assert!(find(paths)?.is_none());
        assert!(find(vec!["palette.py".into()])?.is_none());
        Ok(())
    }
}
