//! Follow identifiers from verified hits to statements that use them.
//! Only replace tail positions on a prose page. A matching identifier is
//! lexical evidence, not a claim that a call edge resolved.
use super::*;
use std::collections::HashSet;

fn identifiers(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

// Walk the complete, verified syntax tree so a chunk boundary inside a
// block comment or multiline string cannot turn text into code. Only keep
// positions of requested names. A syntax hit does not establish binding.
#[derive(Default)]
struct Uses {
    sites: HashMap<String, Vec<(usize, bool)>>,
    guarded_returns: Vec<usize>,
}

impl Uses {
    fn parse(path: &Path, src: &str, keys: &HashSet<&str>) -> Option<Self> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::parse::grammar(path)?).ok()?;
        let tree = parser.parse(src, None)?;
        let mut cursor = tree.walk();
        let mut uses = Self::default();
        loop {
            let node = cursor.node();
            if matches!(node.kind(), "return_expression" | "return_statement") {
                let mut parent = node.parent();
                while let Some(ancestor) = parent {
                    if crate::parse::function_boundary(ancestor) {
                        break;
                    }
                    if ancestor.child_by_field_name("condition").is_some() {
                        uses.guarded_returns.push(node.start_position().row + 1);
                        break;
                    }
                    parent = ancestor.parent();
                }
            }
            if (crate::parse::identifier_token(node.kind())
                || matches!(node.kind(), "constant" | "simple_identifier"))
                && !node.is_missing()
            {
                let name = &src[node.byte_range()];
                if keys.contains(name)
                    && let Some(decision) = use_context(node)
                {
                    uses.sites
                        .entry(name.to_owned())
                        .or_default()
                        .push((node.start_position().row + 1, decision));
                }
            }
            if !node.is_extra() && !node.is_error() && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return Some(uses);
                }
            }
        }
    }

    // A conditional exit in the same passage breaks ties between uses.
    // It does not prove that this particular value controls the exit.
    fn guarded_return(&self, start: usize, end: usize) -> bool {
        let at = self.guarded_returns.partition_point(|&n| n < start);
        self.guarded_returns.get(at).is_some_and(|&n| n <= end)
    }

    fn in_range(&self, key: &str, start: usize, end: usize) -> Option<bool> {
        let sites = self.sites.get(key)?;
        sites[sites.partition_point(|s| s.0 < start)..]
            .iter()
            .take_while(|s| s.0 <= end)
            .map(|s| s.1)
            .max()
    }
}

fn use_context(mut node: tree_sitter::Node<'_>) -> Option<bool> {
    while let Some(parent) = node.parent() {
        if parent.child_by_field_name("name") == Some(node)
            && crate::parse::function_boundary(parent)
        {
            return None;
        }
        if parent.child_by_field_name("condition") == Some(node)
            || parent.child_by_field_name("index") == Some(node)
            || matches!(parent.kind(), "return_expression" | "return_statement")
        {
            return Some(true);
        }
        if crate::parse::function_boundary(parent) {
            break;
        }
        node = parent;
    }
    Some(false)
}

impl CodeIndex<'_> {
    pub(super) fn companions(
        &self,
        request: &Query<'_>,
        hits: &mut Vec<Hit>,
        verified: &mut Verified,
        limit: usize,
        protected: &[Location],
    ) -> Result<()> {
        let testing = request.intent.has(Intent::TESTS);
        if hits.len() == limit && replaceable(hits, testing, protected).is_none() {
            return Ok(());
        }
        // Use declarations from the verified page, including short and
        // lowercase names. Prefer explicit names, then preserve retrieval
        // order so common types cannot crowd out specific fields.
        let requested = identifiers(&request.retrieval).collect::<HashSet<_>>();
        let mut known = HashSet::new();
        let mut keys = hits
            .iter()
            .filter_map(|hit| {
                let loc = &hit.location;
                let name = loc.name.rsplit("::").next()?;
                (matches!(loc.kind.as_str(), "constant" | "field" | "type")
                    && literal::identifier(name)
                    && known.insert(name))
                .then_some(name)
            })
            .collect::<Vec<_>>();
        if keys.is_empty() {
            return Ok(());
        }
        keys.sort_by_key(|name| !requested.contains(name));
        let mut additions = Vec::new();
        let mut find = self.db.prepare_cached(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,c.first_line,c.last_line
             FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND c.id=? AND s.is_test=0 AND s.kind='function'",
        )?;
        let lookup = self.document_lookup()?;
        let mut files = HashMap::new();
        for key in keys {
            let phrase = terms(key);
            if phrase.trim().is_empty() {
                continue;
            }
            let query = format!("body:\"{}\"", phrase.trim());
            let mut best = None;
            for row in self.passage_rows(lookup, &query, true)? {
                let Some(body) = row.body else { continue };
                if !identifiers(&body).any(|s| s == key)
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
                if request.excludes(&loc.path)
                    || source::test_path(&loc.path)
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
                if !files.contains_key(&loc.path) {
                    let uses =
                        verified_source(verified, Path::new(self.project), &loc.path, r.get(5)?)?
                            .and_then(|src| Uses::parse(Path::new(&loc.path), &src, &known))
                            .unwrap_or_default();
                    files.insert(loc.path.clone(), uses);
                }
                let Some(decision) = files[&loc.path].in_range(key, start, end) else {
                    continue;
                };
                // A continuation of a known definition outranks a same-file
                // mention, followed by a value used for a decision or output.
                // Equal evidence retains the existing passage retrieval order.
                let score = (
                    hits.iter()
                        .any(|h| h.location.path == loc.path && h.location.start == loc.start),
                    hits.iter().any(|h| h.location.path == loc.path),
                    decision,
                    files[&loc.path].guarded_return(start, end),
                );
                if best.as_ref().is_some_and(|(s, _)| *s >= score) {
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
    fn only_real_conditional_exits_break_ties() {
        for (path, source) in [
            (
                "lib.rs",
                "fn f() { log(LIMIT); /* if x { return; } */\nif ready() { return; }\nreturn; }",
            ),
            (
                "lib.py",
                "def f():\n    log(LIMIT) # if ready: return\n    if ready: return\n    return",
            ),
            (
                "lib.js",
                "function f() { log('if (ready) return');\nif (ready) return;\nreturn; }",
            ),
        ] {
            let uses = Uses::parse(Path::new(path), source, &HashSet::from(["LIMIT"])).unwrap();
            let end = source.lines().count();
            assert!(!uses.guarded_return(1, end - 2), "{path}");
            assert!(uses.guarded_return(end - 1, end - 1), "{path}");
            assert!(!uses.guarded_return(end, end), "{path}");
        }
    }

    #[test]
    fn companion_uses_include_language_specific_identifiers() {
        for (path, source) in [
            ("lib.rb", "def read\n  LIMIT\nend"),
            ("lib.swift", "func read() -> Int { return LIMIT }"),
            ("lib.kt", "fun read(): Int { return LIMIT }"),
        ] {
            let uses = Uses::parse(Path::new(path), source, &HashSet::from(["LIMIT"])).unwrap();
            assert!(
                uses.in_range("LIMIT", 1, source.lines().count()).is_some(),
                "{path}"
            );
        }
    }

    #[test]
    fn syntax_distinguishes_decisions_from_literals_and_plain_mentions() {
        for (path, source) in [
            (
                "lib.rs",
                "fn f(){ let s = r#\"if LIMIT\"#;\nlog(LIMIT);\nif LIMIT > 0 {} }",
            ),
            (
                "lib.py",
                "def f():\n    print('return LIMIT')\n    log(LIMIT)\n    return LIMIT",
            ),
            (
                "lib.js",
                "function f(){ /* if LIMIT */\nlog(LIMIT);\nreturn LIMIT; }",
            ),
        ] {
            let evidence = Uses::parse(Path::new(path), source, &HashSet::from(["LIMIT"])).unwrap();
            let end = source.lines().count();
            assert_eq!(evidence.in_range("LIMIT", 1, end - 2), None, "{path}");
            assert_eq!(
                evidence.in_range("LIMIT", end - 1, end - 1),
                Some(false),
                "{path}"
            );
            assert_eq!(evidence.in_range("LIMIT", end, end), Some(true), "{path}");
        }
    }

    #[test]
    fn short_declaration_after_repeated_hits_can_nominate_a_use() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        let dir = project(&[
            ("config.py", "TTL = 30\n"),
            ("cache.py", "def valid(age):\n    return age < TTL\n"),
        ])?;
        let root = dir.path().canonicalize()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let decl = index
            .search("TTL", 8, false, &[])?
            .hits
            .into_iter()
            .find(|h| h.location.kind == "constant")
            .unwrap();
        let mut hits = vec![literal::line_hit("other.py", "sample", 1, "# unused".into()); 5];
        hits.push(decl);
        let mut check = Verified::new(vec!["cache.py".into(), "config.py".into()]);
        index.companions(
            &Query::parse("where does TTL apply"),
            &mut hits,
            &mut check,
            8,
            &[],
        )?;
        assert_eq!(hits.last().unwrap().location.path, "cache.py");
        Ok(())
    }

    #[test]
    fn use_must_be_visible_current_and_in_this_project() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        let a = project(&[
            ("defaults.py", "BUFFER_LIMIT = 30\n"),
            ("reader.py", "def read_packet():\n    return BUFFER_LIMIT\n"),
            (
                "comment.py",
                "def mention():\n    return 0  # if BUFFER_LIMIT[0]\n",
            ),
            (
                "string.py",
                "def example():\n    return 'if BUFFER_LIMIT[0]'\n",
            ),
            ("doc.rs", "fn example() { /* return BUFFER_LIMIT */ }"),
            ("note.js", "function example() { return 'BUFFER_LIMIT'; }"),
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
            index.companions(
                &Query::parse("where is the buffer used"),
                &mut hits,
                &mut check,
                8,
                &[],
            )?;
            Ok(hits)
        };
        for path in ["comment.py", "string.py", "doc.rs", "note.js"] {
            assert_eq!(follow(&[path])?.len(), 1, "{path}");
            let results = follow(&[path, "reader.py"])?;
            assert_eq!(results[1].location.path, "reader.py");
        }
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
