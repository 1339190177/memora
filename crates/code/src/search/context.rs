//! Compact, project-bound edit evidence. Preserve search order and source coordinates.
use super::{CodeIndex, digest, read};
use anyhow::Result;
use memora_storage::sensitive;
use rusqlite::params;
use serde::Serialize;
use std::{collections::HashSet, path::Path};

const MAX_SOURCE_BYTES: usize = 8192;
const MAX_EXCERPT_BYTES: usize = 3072;

#[derive(Serialize, Debug)]
pub struct CodeContext {
    pub targets: Vec<ContextExcerpt>,
    pub related_definitions: Vec<ContextExcerpt>,
    pub relevant_tests: Vec<ContextExcerpt>,
    pub truncated: bool,
    pub literal_only: bool,
    pub semantic: bool,
    pub offline: bool,
    pub stale: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct ContextExcerpt {
    pub rank: usize,
    pub path: String,
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub snippet: String,
}

impl CodeIndex<'_> {
    /// Return a small evidence set, without exposing the ranking graph or history.
    pub fn context(&self, query: &str) -> Result<CodeContext> {
        anyhow::ensure!(!sensitive(query), "sensitive query");
        let results = self.search(query, 12, true, &[])?;
        let mut out = CodeContext {
            targets: vec![],
            related_definitions: vec![],
            relevant_tests: vec![],
            truncated: false,
            literal_only: results.literal_only,
            semantic: results.semantic,
            offline: results.offline,
            stale: results.stale,
        };
        let names: HashSet<_> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| s.len() >= 3)
            .collect();
        let mut seen = HashSet::new();
        let mut remaining = MAX_SOURCE_BYTES;
        if !results
            .hits
            .iter()
            .any(|h| crate::navigation::test_file(&h.location.path))
            && let Some(test) = crate::navigation::test_excerpt(self, query)?
        {
            if test.snippet.len() <= MAX_EXCERPT_BYTES {
                remaining -= test.snippet.len();
                out.relevant_tests.push(test);
            } else {
                out.truncated = true;
            }
        }
        for (index, hit) in results.hits.into_iter().enumerate() {
            let loc = hit.location;
            let path = loc.path;
            let test = crate::navigation::test_file(&path);
            if sensitive(&path) || !seen.insert(path.clone()) {
                continue;
            }
            if (test && !out.relevant_tests.is_empty()) || (!test && out.targets.len() >= 4) {
                out.truncated = true;
                continue;
            }
            // Literal and document hits have no verified index digest. Never
            // expand them beyond the excerpt returned by search.
            let source = if let Some(Some(expected)) = results.checked.get(&path) {
                let src = read(Path::new(self.project), &path)?;
                let Some(src) = src.filter(|s| digest(s) == *expected) else {
                    out.stale.push(path);
                    continue;
                };
                if !crate::navigation::admissible(&path, &src) {
                    out.truncated = true;
                    continue;
                }
                Some(src)
            } else {
                None
            };
            let mut item = ContextExcerpt {
                rank: index + 1,
                path: path.clone(),
                name: loc.name,
                start: hit.snippet_start,
                end: hit.snippet_end,
                snippet: hit.snippet,
            };
            if !results.literal_only
                && let Some(src) = &source
                && src.len() <= MAX_EXCERPT_BYTES.min(remaining)
                && src.lines().count() <= 40
            {
                item.start = 1;
                item.end = src.lines().count();
                item.snippet = src.clone();
            }
            if item.snippet.len() > MAX_EXCERPT_BYTES.min(remaining) || sensitive(&item.snippet) {
                out.truncated = true;
                continue;
            }
            remaining -= item.snippet.len();
            if test {
                out.relevant_tests.push(item);
                continue;
            }
            let covered = item.start..=item.end;
            out.targets.push(item);
            let Some(src) = source.filter(|_| !results.literal_only) else {
                continue;
            };
            if covered.start() == &1 && *covered.end() >= src.lines().count() {
                continue;
            }
            // A guard may be ranked highly while the requested concrete
            // definitions live further down in the same file.
            let mut stmt = self.db.prepare_cached(
                "SELECT s.name,s.first_line,s.last_line FROM code_symbol s
                 JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path=? AND f.digest=?
                 ORDER BY s.first_line,s.id",
            )?;
            let mut rows = stmt.query(params![self.project, path, digest(&src)])?;
            let lines: Vec<_> = src.lines().collect();
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let start = row.get::<_, u32>(1)? as usize;
                if !names.contains(name.as_str()) || covered.contains(&start) || start == 0 {
                    continue;
                }
                let last = row.get::<_, u32>(2)? as usize;
                let end = last.min(start + 11).min(lines.len());
                out.truncated |= end < last;
                if end < start {
                    continue;
                }
                let snippet = lines[start - 1..end].join("\n");
                if snippet.len() > remaining.min(1024)
                    || sensitive(&snippet)
                    || out.related_definitions.len() >= 4
                {
                    out.truncated = true;
                    continue;
                }
                remaining -= snippet.len();
                out.related_definitions.push(ContextExcerpt {
                    rank: index + 1,
                    path: path.clone(),
                    name,
                    start,
                    end,
                    snippet,
                });
            }
        }
        Ok(out)
    }
}
