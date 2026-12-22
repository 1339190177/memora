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
        // Only inspect indexed declarations on visible, current source lines.
        // A matching line inside a comment or string is not an assignment.
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,f.digest,s.first_line FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE s.name=?1 AND s.kind='constant' AND f.project=?2",
        )?;
        let mut rows = stmt.query(params![key, self.project])?;
        let mut found = None;
        let mut checked = 0;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(0)?.as_str()?;
            if !source.preferred(path, false) || !verified.allowed.contains(path)? {
                continue;
            }
            checked += 1;
            if checked > 8 {
                return Ok(None);
            }
            let Some(src) = verified_source(verified, Path::new(self.project), path, row.get(1)?)?
            else {
                continue;
            };
            let n = row.get::<_, u32>(2)? as usize;
            let Some(line) = src.lines().nth(n.saturating_sub(1)) else {
                continue;
            };
            let Some((lhs, value)) = line.split_once('=') else {
                continue;
            };
            if !lhs
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|token| token == key)
                || value.starts_with(['=', '>'])
                || value.trim().is_empty()
            {
                continue;
            }
            if found.is_some() || memora_storage::sensitive(line) {
                return Ok(None);
            }
            found = Some(literal::line_hit(
                path,
                key,
                n,
                line.chars().take(400).collect(),
            ));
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
        let insert = |path: &str, src: &str| -> Result<()> {
            std::fs::write(root.join(path), src)?;
            db.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![index.project, path, crate::digest(src)],
            )?;
            let file = db.last_insert_rowid();
            for sym in crate::parse::extract_path(Path::new(path), src)?.0 {
                db.execute(
                    "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls)
                     VALUES(?,?,?,?,?,?,'','[]')",
                    params![file, sym.name, sym.qualified, sym.kind, sym.start as i64, sym.end as i64],
                )?;
            }
            Ok(())
        };
        for path in ["palette.py", "defaults.py"] {
            insert(path, "LOG_LEVEL == 2\nLOG_LEVEL_MAX = 3\nLOG_LEVEL = 1")?;
        }
        insert("legacy.rs", "/*\nLOG_LEVEL = 2\n*/")?;
        insert("palette.rs", "const LOG_LEVEL: u8 = 1;")?;
        assert!(find(vec!["legacy.rs".into()])?.is_none());
        assert_eq!(
            find(vec!["legacy.rs".into(), "palette.rs".into()])?
                .unwrap()
                .location
                .path,
            "palette.rs"
        );
        assert!(find(vec![])?.is_none());
        assert!(find(vec!["palette.py".into(), "defaults.py".into()])?.is_none());
        assert_eq!(find(vec!["palette.py".into()])?.unwrap().location.start, 3);
        let mut paths = (0..10).map(|n| format!("file{n}.py")).collect::<Vec<_>>();
        std::fs::create_dir(root.join("tests"))?;
        for i in 0..10 {
            let path = format!("tests/case{i}.py");
            insert(&path, "LOG_LEVEL = 42")?;
            paths.push(path);
        }
        assert!(find(paths.clone())?.is_none());
        paths.push("palette.py".into());
        assert_eq!(find(paths.clone())?.unwrap().location.start, 3);
        std::fs::write(root.join("palette.py"), "LOG_LEVEL = 2")?;
        assert!(find(paths)?.is_none());
        assert!(find(vec!["palette.py".into()])?.is_none());
        Ok(())
    }
}
