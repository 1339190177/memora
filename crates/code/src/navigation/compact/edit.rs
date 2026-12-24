//! Preserve concrete edit sites in long issue reports. All paths come from the
//! visible index or verified candidates, never directly from a traceback.
use super::{candidates::Seed, *};

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

fn location(line: &str) -> Option<(&str, usize)> {
    let (path, tail) = line.trim().split_once(':')?;
    let (number, _) = tail.split_once(':')?;
    let n = number.parse().ok()?;
    (n > 0 && path.contains('.')).then_some((path, n))
}

fn decorated_start(lines: &[String], mut start: usize) -> usize {
    for _ in 0..3 {
        if start <= 1 || !lines[start - 2].trim_start().starts_with('@') {
            break;
        }
        start -= 1;
    }
    start
}

impl Plan {
    pub(super) fn edit_sites(
        &mut self,
        index: &CodeIndex<'_>,
        report: &str,
        allowed: &HashSet<String>,
        wrappers: &[&Seed],
    ) -> Result<()> {
        let title = report.lines().next().unwrap_or_default();
        let mut sites = Vec::new();
        let terms: HashSet<_> = words(report).collect();
        // Prefer the innermost frames. Ignore out-of-range coordinates and fixtures.
        for (path, line) in report.lines().rev().filter_map(location).take(8) {
            if let Some(file) = self.files.iter().position(|f| {
                f.path == path && line <= f.lines.len() && super::super::category(path) == "code"
            }) {
                sites.push((file, line.saturating_sub(3).max(1), line + 3, path, 234.));
            }
        }
        let mut lookup = index.db.prepare_cached(
            "SELECT f.path,f.digest,s.first_line,s.last_line,s.kind FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE s.name=? AND f.project=? AND s.is_test=0
             AND s.kind IN ('function','method','class','type','struct','interface','enum')
             ORDER BY f.path,s.first_line,s.id LIMIT 5",
        )?;
        // Multiple unqualified compound types often describe a relationship.
        // Let the existing dependency ranking distribute their source budget.
        let relational = words(title)
            .filter(|w| {
                w.chars().filter(|c| c.is_uppercase()).count() >= 2
                    && w.chars().any(char::is_lowercase)
            })
            .take(2)
            .count()
            == 2;
        let mut seen = HashSet::new();
        for name in words(title)
            .filter(|s| {
                (4..=80).contains(&s.len())
                    && (s.contains('_')
                        || s.starts_with(char::is_uppercase)
                        || title.contains(&format!("{s}("))
                        || title.contains(&format!("`{s}`")))
            })
            .filter(|s| seen.insert(*s))
            .take(8)
        {
            let mut rows = lookup.query(params![name, self.project])?;
            let mut matches = Vec::new();
            while let Some(row) = rows.next()? {
                let path: String = row.get(0)?;
                if !allowed.contains(&path) || super::super::category(&path) != "code" {
                    continue;
                }
                let kind: String = row.get(4)?;
                let callable = matches!(kind.as_str(), "function" | "method");
                // A type can exist in both a public facade and a backing module.
                // Require the declaration itself to corroborate an ambiguous name.
                matches.push((
                    path,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)? as usize,
                    row.get::<_, u32>(3)? as usize,
                    callable,
                ));
            }
            if matches.len() > 4 {
                continue;
            }
            let ambiguous = matches.len() > 1;
            // A qualified method shared by several owners already has a
            // scoped search ranking. Do not lift all namesakes above it.
            if ambiguous && title.contains(&format!(".{name}")) && matches.iter().any(|m| m.4) {
                continue;
            }
            for (path, hash, start, end, callable) in matches {
                if relational && !callable && !title.contains(&format!("{name}.")) {
                    continue;
                }
                let Some(file) = self.file(allowed, &path, Some(&hash))? else {
                    continue;
                };
                let lines = &self.files[file].lines;
                if start == 0 || end < start || end > lines.len() {
                    continue;
                }
                let corroborated = words(&lines[start - 1]).any(|w| {
                    w != name && w.len() >= 4 && words(title).any(|t| t.eq_ignore_ascii_case(w))
                });
                if ambiguous
                    && !callable
                    && !corroborated
                    && !self.items.iter().any(|e| {
                        e.file == file && e.start <= end && e.end >= start && e.score >= 155.
                    })
                {
                    continue;
                }
                let score = if callable || corroborated { 225. } else { 184. };
                let last = if end - start < 70 { end } else { start + 15 };
                let start = decorated_start(lines, start);
                sites.push((file, start, last, name, score));
            }
        }
        // A ranked wrapper in a second module can expose the same operation
        // under a receiver prefix. Keep its decorators with the declaration.
        for seed in wrappers {
            if sites.iter().any(|&(file, _, _, name, _)| {
                file != seed.file
                    && name.contains('_')
                    && seed
                        .symbol
                        .strip_suffix(name)
                        .is_some_and(|p| p.ends_with('_'))
            }) {
                let lines = &self.files[seed.file].lines;
                let first = decorated_start(lines, seed.start);
                sites.push((seed.file, first, seed.end, seed.symbol.as_str(), 217.));
            }
        }
        let owners: HashSet<_> = sites.iter().map(|s| s.0).collect();
        // With one verified owner, favor its implementation over incidental
        // mentions. Keep graph edges, explicit paths and tests available.
        for e in &mut self.items {
            if owners.contains(&e.file) && e.role == Role::Definition && e.end > e.start {
                e.score += if owners.len() == 1 { 12. } else { 6. };
            }
        }
        for (file, start, end, name, score) in sites {
            let seed = Seed {
                file,
                start,
                end,
                symbol: name.into(),
                origin: Origin::Companion,
                role: Role::Definition,
                score,
                confidence: 1.,
            };
            self.offer(&seed, start, end, score);
            // Keep imported call targets with the body that uses them.
            let lines = &self.files[file].lines;
            let used: HashSet<_> = lines[start - 1..end.min(lines.len())]
                .iter()
                .flat_map(|l| words(l))
                .filter(|w| w.len() >= 4 && terms.contains(*w))
                .collect();
            let imports = lines
                .iter()
                .take((start - 1).min(160))
                .enumerate()
                .filter_map(|(i, line)| {
                    let code = line.trim_start();
                    ((code.starts_with("from ")
                        || code.starts_with("import ")
                        || code.starts_with("use "))
                        && words(code).any(|w| !matches!(w, "from" | "import") && used.contains(w)))
                    .then_some(i + 1)
                })
                .take(3)
                .collect::<Vec<_>>();
            for n in imports {
                // Preserve the insertion point and adjacent import group.
                self.offer(&seed, n.saturating_sub(1).max(1), n + 1, score - 24.);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_site_keeps_import_decorators_and_indentation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let src = format!(
            "from wire import decode_payload\n{}\n@route\n@logged\ndef parse_invoice(data):\n    if data:\n        return decode_payload(data)\n    return None\n",
            "# irrelevant filler\n".repeat(80)
        );
        std::fs::write(root.join("api.py"), &src)?;
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = || CodeIndex::new(&db, root.to_str().unwrap());
        index().refresh()?;
        let mut nav = NavigationSession::default();
        let report = format!(
            "Fix parse_invoice(data)\n{}",
            "decode_payload fails for an empty invoice. ".repeat(5)
        );
        let page = nav.compact(
            index(),
            &report,
            NavigationOptions {
                semantic: false,
                ..NavigationOptions::default()
            },
            Budget::new(Some(512), None)?,
        )?;
        let ranges = &page.entries[0].ranges;
        assert!(
            ranges
                .iter()
                .any(|r| r.text.contains("from wire import decode_payload"))
        );
        assert!(ranges.iter().any(|r| r.text.contains("@route\n@logged\ndef parse_invoice(data):\n    if data:\n        return decode_payload(data)\n    return None")));
        for r in ranges {
            assert_eq!(
                r.text,
                src.lines()
                    .skip(r.start - 1)
                    .take(r.end - r.start + 1)
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        Ok(())
    }

    #[test]
    fn frames_only_promote_verified_in_bounds_source() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../schema.sql"))?;
        let index = CodeIndex::new(&db, ".");
        let mut plan = Plan {
            head: None,
            id: String::new(),
            project: ".".into(),
            files: ["src/lib.py", "tests/test_app.py"]
                .into_iter()
                .map(|p| File {
                    path: p.into(),
                    hash: String::new(),
                    lines: vec!["    return 1".into(); 30],
                })
                .collect(),
            items: vec![],
            trace_items: vec![],
            limit: 6,
            semantic: false,
            offline: false,
        };
        plan.edit_sites(&index,"unexpected failure\nsrc/lib.py:0: error\n../src/lib.py:10: error\ntests/test_app.py:3: error\nsrc/lib.py:31: error\nsrc/lib.py:25: error",&HashSet::new(),&[])?;
        assert_eq!(plan.items.len(), 1);
        let e = &plan.items[0];
        assert_eq!((e.file, e.start, e.end), (0, 22, 28));
        Ok(())
    }
}
