//! Follow identifiers from verified hits to statements that use them.
//! Only replace tail positions on a prose page. A matching identifier is
//! lexical evidence, not a claim that a call edge resolved.
use super::*;
use std::collections::HashSet;

fn identifiers(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

fn settings(body: &str) -> impl Iterator<Item = &str> {
    body.lines().filter_map(|line| {
        let (_, arg) = line.split_once(".get(")?;
        let quote = arg.chars().next()?;
        if !matches!(quote, '\'' | '"') {
            return None;
        }
        let (key, _) = arg[1..].split_once(quote)?;
        (key.contains(' ')
            && key.len() <= 64
            && key.chars().all(|c| c.is_alphanumeric() || c == ' '))
        .then_some(key)
    })
}

impl CodeIndex<'_> {
    pub(super) fn companions(
        &self,
        task: &str,
        hits: &mut Vec<Hit>,
        verified: &mut Verified,
        limit: usize,
        protected: &[Location],
    ) -> Result<()> {
        let testing = Intent::detect(task) == Intent::Tests;
        if hits.len() == limit && replaceable(hits, testing, protected).is_none() {
            return Ok(());
        }
        let defaults = task.contains("默认") || task.to_ascii_lowercase().contains("default");
        let mut clues = Vec::new();
        let mut known = HashSet::new();
        let mut settings_keys = Vec::new();
        for (rank, hit) in hits.iter().take(8).enumerate() {
            let loc = &hit.location;
            let name = loc.name.rsplit("::").next().unwrap_or_default();
            if defaults {
                settings_keys.extend(settings(&hit.snippet).map(str::to_owned));
                if let Some(suffix) = name.strip_prefix("compile") {
                    let key = terms(suffix);
                    if key.trim().len() >= 3 {
                        settings_keys.push(key.trim().to_owned());
                    }
                }
            }
            if rank < 4
                && matches!(loc.kind.as_str(), "constant" | "field" | "type")
                && name.len() >= 5
                && literal::identifier(name)
            {
                clues.push((name, false));
            }
        }
        let mut additions = Vec::new();
        let mut prioritized = settings_keys
            .iter()
            .map(|s| (s.as_str(), true))
            .collect::<Vec<_>>();
        if let Some(first) = hits.first() {
            prioritized.extend(
                identifiers(&first.snippet)
                    .filter(|s| {
                        (8..=128).contains(&s.len())
                            && s.starts_with(|c: char| c.is_ascii_uppercase())
                            && (s.contains('_')
                                || s.chars().filter(char::is_ascii_uppercase).count() >= 3)
                    })
                    .take(2)
                    .map(|s| (s, false)),
            );
        }
        prioritized.extend(clues);
        if prioritized.is_empty() {
            return Ok(());
        }
        let mut find = self.db.prepare_cached(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,c.first_line,c.last_line
             FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND c.id=? AND s.is_test=0 AND s.kind='function'",
        )?;
        let lookup = self.document_lookup()?;
        for (key, setting) in prioritized.into_iter().filter(|c| known.insert(*c)).take(5) {
            let phrase = terms(key);
            if phrase.trim().is_empty() {
                continue;
            }
            let query = if setting {
                format!("body:\"set {}\"", phrase.trim())
            } else {
                format!("body:\"{}\"", phrase.trim())
            };
            let setters = [format!(".set('{key}'"), format!(".set(\"{key}\"")];
            let mut best = None;
            for row in self
                .passage_rows(lookup, &query, true)?
                .into_iter()
                .take(64)
            {
                let Some(body) = row.body else { continue };
                let relevant = body.lines().any(|line| {
                    let t = line.trim_start();
                    if t.starts_with("//") || t.starts_with('#') || t.starts_with('*') {
                        return false;
                    }
                    if setting {
                        return setters.iter().any(|setter| line.contains(setter));
                    }
                    identifiers(line).any(|s| s == key)
                });
                if !relevant
                    || memora_storage::sensitive(&body)
                    || body.lines().any(memora_storage::sensitive)
                {
                    continue;
                }
                let mut rows = find.query(params![self.project, row.chunk])?;
                let Some(r) = rows.next()? else { continue };
                let loc = location(r)?;
                let start = r.get::<_, i64>(6)? as usize;
                let end = r.get::<_, i64>(7)? as usize;
                if source::test_path(&loc.path)
                    || generated(&loc.path)
                    || additions
                        .iter()
                        .any(|h: &Hit| h.location.path == loc.path && h.location.start == loc.start)
                    || hits.iter().any(|h| {
                        h.location.path == loc.path
                            && h.snippet_start <= start
                            && h.snippet_end >= end
                    })
                {
                    continue;
                }
                let score = usize::from(
                    hits.iter()
                        .any(|h| h.location.name == loc.name && h.location.path == loc.path),
                ) * 6
                    + usize::from(body.lines().any(|l| {
                        l.contains(key)
                            && (l.contains("return ") || l.contains("if ") || l.contains('['))
                    })) * 2
                    + usize::from(hits.iter().take(3).any(|h| h.location.path == loc.path)) * 3
                    + usize::from(body.contains("return ") && body.contains("if "));
                if best.as_ref().is_some_and(|(s, _)| *s >= score)
                    || !verify(verified, Path::new(self.project), &loc.path, r.get(5)?)?
                {
                    continue;
                }
                best = Some((
                    score,
                    Hit {
                        location: loc,
                        snippet_start: start,
                        snippet_end: end,
                        snippet: body,
                        opening_lines: vec![],
                        purpose: None,
                        calls: vec![],
                        callers: vec![],
                        callees: vec![],
                        expanded_from: None,
                        imported_from: None,
                        implementation_basis: None,
                        identifier: Some(key.into()),
                        lexical_rank: None,
                        similarity: None,
                        references: vec![],
                    },
                ));
            }
            if let Some((_, hit)) = best {
                additions.push(hit);
            }
            if additions.len() == 2 {
                break;
            }
        }
        for addition in additions {
            if hits.len() == limit {
                let Some(i) = replaceable(hits, testing, protected) else {
                    break;
                };
                hits.remove(i);
            }
            hits.push(addition);
        }
        Ok(())
    }
}

// A function in the same file can be the very implementation the task asks
// for. Prefer displacing fields and unrelated tests, never explicit matches.
fn replaceable(hits: &[Hit], testing: bool, protected: &[Location]) -> Option<usize> {
    hits.iter()
        .enumerate()
        .skip(4)
        .filter(|(i, h)| {
            (*i > 4 || matches!(h.location.kind.as_str(), "field" | "constant"))
                && !protected.iter().any(|p| {
                    p.start == h.location.start
                        && p.path == h.location.path
                        && p.name == h.location.name
                })
                && h.identifier.is_none()
                && h.expanded_from.is_none()
                && (h.location.kind == "type" || h.imported_from.is_none())
                && h.references.is_empty()
                && !(testing && source::test_path(&h.location.path) && h.location.kind != "type")
                && !(h.location.kind == "constant"
                    && hits
                        .iter()
                        .take(5)
                        .any(|lead| identifiers(&lead.snippet).any(|s| s == h.location.name)))
        })
        .max_by_key(|(_, h)| {
            let l = &h.location;
            match l.kind.as_str() {
                _ if source::test_path(&l.path) => 4,
                "field" => 3,
                "constant" | "type" => 2,
                _ => 1,
            }
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn project(files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        for (path, src) in files {
            fs::write(dir.path().join(path), src)?;
        }
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(dir.path())
                    .status()?
                    .success()
            );
        }
        Ok(dir)
    }

    #[test]
    fn use_must_be_visible_current_and_in_this_project() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        let a = project(&[
            ("defaults.py", "BUFFER_LIMIT = 30\n"),
            ("reader.py", "def read_packet():\n    return BUFFER_LIMIT\n"),
            (
                "test_reader.py",
                "def test_read():\n    assert BUFFER_LIMIT\n",
            ),
        ])?;
        let b = project(&[("other.py", "def unrelated():\n    return BUFFER_LIMIT\n")])?;
        let root = a.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        CodeIndex::new(&db, b.path().canonicalize()?.to_str().unwrap()).refresh()?;
        let mut hit = index
            .search("BUFFER_LIMIT", 8, false, &[])?
            .hits
            .into_iter()
            .find(|h| h.location.kind == "constant")
            .unwrap();
        hit.identifier = None;
        let follow = |paths: &[&str]| -> Result<Vec<Hit>> {
            let mut hits = vec![hit.clone()];
            let mut check = Verified::new(paths.iter().map(|s| s.to_string()).collect());
            index.companions("where is the buffer used", &mut hits, &mut check, 8, &[])?;
            Ok(hits)
        };
        let visible = ["reader.py", "test_reader.py", "other.py"];
        let result = follow(&visible)?;
        assert_eq!(result.len(), 2);
        assert_eq!(result[1].location.path, "reader.py");
        assert_eq!(result[1].identifier.as_deref(), Some("BUFFER_LIMIT"));
        assert_eq!(follow(&["other.py", "test_reader.py"])?.len(), 1);
        fs::write(root.join("reader.py"), "def read_packet(): return 0\n")?;
        assert_eq!(follow(&visible)?.len(), 1);

        let mut page = vec![hit; 8];
        for h in &mut page {
            h.location.kind = "function".into();
        }
        page[0].snippet = "return BUFFER_LIMIT".into();
        page[5].location.kind = "constant".into();
        page[6].location.path = "test_reader.py".into();
        page[7].location.kind = "field".into();
        assert_eq!(replaceable(&page, true, &[]), Some(7));
        assert_eq!(
            replaceable(&page, true, std::slice::from_ref(&page[7].location)),
            None
        );
        page[7].identifier = Some("exact".into());
        assert_eq!(replaceable(&page, true, &[]), None);
        assert_eq!(replaceable(&page, false, &[]), Some(6));
        Ok(())
    }

    #[test]
    fn complete_constants_respects_eof_hash_and_sensitive_lines() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        let dir = project(&[("defaults.py", "BUFFER_LIMIT = 30\nMAX_COUNT = 20\n")])?;
        let root = dir.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let mut result = index.search("BUFFER_LIMIT", 1, false, &[])?;
        result.complete_functions()?;
        assert_eq!(
            (result.hits[0].snippet_start, result.hits[0].snippet_end),
            (1, 2)
        );
        assert!(result.hits[0].snippet.contains("MAX_COUNT"));
        let src = "BUFFER_LIMIT = 30\n# api_key=secret\n";
        fs::write(root.join("defaults.py"), src)?;
        result.hits[0].snippet = "BUFFER_LIMIT = 30".into();
        result.hits[0].snippet_end = 1;
        result.complete_functions()?;
        assert_eq!(result.hits[0].snippet_end, 1);
        result
            .checked
            .insert("defaults.py".into(), Some(digest(src)));
        result.complete_functions()?;
        assert_eq!(result.hits[0].snippet, "BUFFER_LIMIT = 30");
        Ok(())
    }
}
