//! Use resolved edges from relevant test bodies. Only spend extra budget on
//! a test when a literal or a distinctive name connects it to the question.
use super::{candidates::Seed, *};
use std::time::{Duration, Instant};

fn overlap(text: &str, terms: &HashSet<String>) -> usize {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() >= 4 && terms.contains(&s.to_ascii_lowercase()))
        .take(3)
        .count()
}

fn literal(line: &str, query: &str) -> bool {
    line.split('"')
        .skip(1)
        .step_by(2)
        .any(|s| s.len() >= 3 && query.contains(&s.to_ascii_lowercase()))
}

impl Plan {
    pub(super) fn assertion_paths(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        query: &str,
    ) -> Result<()> {
        self.assertion_paths_until(
            index,
            allowed,
            query,
            Instant::now() + Duration::from_millis(12),
        )
    }

    fn assertion_paths_until(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        query: &str,
        until: Instant,
    ) -> Result<()> {
        let terms = supplement::words(query);
        let mut tests = index.db.prepare_cached(
            "SELECT s.id,s.name,s.first_line,s.last_line FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path=? AND f.digest=?
             AND s.is_test=1 AND s.kind='function' ORDER BY s.first_line LIMIT 128",
        )?;
        let mut roots = Vec::new();
        for (file, f) in self.files.iter().enumerate().take(16) {
            if !f.path.ends_with(".rs") {
                continue;
            }
            let mut rows = tests.query(params![self.project, f.path, f.hash])?;
            while let Some(r) = rows.next()? {
                if Instant::now() >= until {
                    return Ok(());
                }
                let start = r.get::<_, i64>(2)? as usize;
                let end = r.get::<_, i64>(3)? as usize;
                if start == 0 || end < start || end > f.lines.len() || end - start > 96 {
                    continue;
                }
                let mut assertion = false;
                let mut invokes_named = false;
                let name = r.get::<_, String>(1)?;
                let mut score = if terms.contains(&name.to_ascii_lowercase()) {
                    18
                } else {
                    overlap(&name, &terms) * 3
                };
                for (offset, line) in f.lines[start - 1..end].iter().enumerate() {
                    if line.len() > 512 || line.trim_start().starts_with("//") {
                        continue;
                    }
                    let check = supplement::assertion_covers(&f.lines, start + offset);
                    if !invokes_named && line.contains('_') {
                        invokes_named = line.match_indices('(').any(|(at, _)| {
                            let word = line[..at]
                                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                                .next()
                                .unwrap_or_default();
                            word.contains('_') && terms.contains(&word.to_ascii_lowercase())
                        });
                    }
                    assertion |= check;
                    if literal(line, query) {
                        score += if check { 12 } else { 6 }
                    }
                }
                if invokes_named {
                    score += 9;
                }
                if assertion && score > 0 {
                    roots.push((score, file, start, end, r.get::<_, i64>(0)?))
                }
            }
        }
        roots.sort_by_key(|r| std::cmp::Reverse(r.0));
        let mut edges=index.db.prepare_cached(
            "SELECT line,receiver,confidence,id,name,first_line,last_line,path,digest FROM (
                SELECT c.line AS line,c.col AS col,c.receiver AS receiver,c.confidence AS confidence,
                       s.id AS id,s.name AS name,s.first_line AS first_line,s.last_line AS last_line,
                       f.path AS path,f.digest AS digest
                FROM code_call c JOIN code_symbol s ON s.id=c.target JOIN code_file f ON s.file=f.id
                WHERE c.caller=?1 AND f.project=?2 AND c.confidence>=0.65 AND c.caller!=s.id
                UNION ALL
                SELECT r.line,0,r.receiver,r.confidence,s.id,s.name,s.first_line,s.last_line,f.path,f.digest
                FROM code_rel r JOIN code_symbol s ON s.id=r.target JOIN code_file f ON s.file=f.id
                WHERE r.src=?1 AND r.kind='ASYNC_CALLS' AND f.project=?2 AND r.confidence>=0.65 AND r.src!=s.id
             ) ORDER BY line,col LIMIT 48")?;
        let mut queue = VecDeque::new();
        for (rank, (_, file, start, end, id)) in roots.into_iter().take(3).enumerate() {
            queue.push_back((id, file, start, end, rank, 0, false));
        }
        let mut visited = HashSet::new();
        let mut remaining = 10;
        let mut emitted = HashSet::new();
        while let Some((id, file, start, end, rank, depth, via_named)) = queue.pop_front() {
            if !visited.insert(id) {
                continue;
            }
            let mut rows = edges.query(params![id, self.project])?;
            while let Some(r) = rows.next()? {
                if Instant::now() >= until || remaining == 0 {
                    return Ok(());
                }
                let line = r.get::<_, i64>(0)? as usize;
                if !(start..=end).contains(&line) {
                    continue;
                }
                let site = self.files[file].lines[line - 1].trim();
                let name = r.get::<_, String>(4)?;
                let is_assert = supplement::assertion_covers(&self.files[file].lines, line);
                let explicit = terms.contains(&name.to_ascii_lowercase()) && name.contains('_');
                let named = explicit || overlap(&name, &terms) > 0;
                let exact = literal(site, query);
                if depth == 0 && !is_assert && !named && !exact {
                    continue;
                }
                // Limit a second hop to forwarding code or a name in the question.
                if depth != 0
                    && !named
                    && !via_named
                    && !site.contains("self.")
                    && !site.contains("return ")
                    && !site.trim_end().ends_with(')')
                {
                    continue;
                }
                if !named && r.get::<_, String>(1)? == "*" && is_assert {
                    continue;
                }
                let target = r.get::<_, i64>(3)?;
                if visited.contains(&target) || !emitted.insert((id, target, exact)) {
                    continue;
                }
                let Some(other) = self.file(
                    allowed,
                    &r.get::<_, String>(7)?,
                    Some(&r.get::<_, String>(8)?),
                )?
                else {
                    continue;
                };
                let first = r.get::<_, i64>(5)? as usize;
                let last = r.get::<_, i64>(6)? as usize;
                if first == 0 || last < first || last > self.files[other].lines.len() {
                    continue;
                }
                let confidence = r.get::<_, f32>(2)?;
                let score = 119. - rank as f32 * 15. - depth as f32 * 24.
                    + if explicit || via_named {
                        95.
                    } else if named {
                        11.
                    } else {
                        0.
                    }
                    + if is_assert && exact { 68. } else { 0. };
                let call = Seed {
                    file,
                    start: line,
                    end: line,
                    symbol: name,
                    score,
                    role: if is_assert { Role::Test } else { Role::Call },
                    confidence,
                    origin: Origin::Graph,
                };
                self.offer(&call, line, line, score + 3.);
                let def = Seed {
                    file: other,
                    start: first,
                    end: last,
                    role: Role::Definition,
                    ..call
                };
                if last - first <= 20 {
                    self.offer(&def, first, last, score);
                } else {
                    let body = &self.files[other].lines;
                    let mut sites = (first + 1..=last.min(first + 96))
                        .filter_map(|n| {
                            let s = body[n - 1].trim();
                            if s.len() > 512 || s.starts_with("//") {
                                return None;
                            }
                            let gain = overlap(s, &terms) * 3
                                + usize::from(
                                    s.contains("return ")
                                        || s.starts_with("if ")
                                        || s.contains(" = "),
                                );
                            (gain > 0).then_some((std::cmp::Reverse(gain), n))
                        })
                        .collect::<Vec<_>>();
                    sites.sort_unstable();
                    for (_, n) in sites.into_iter().take(3) {
                        self.offer(&def, n, (n + 1).min(last), score);
                    }
                }
                remaining -= 1;
                if depth == 0 {
                    let next = (target, other, first, last, rank, 1, explicit);
                    if explicit {
                        queue.push_front(next);
                    } else {
                        queue.push_back(next);
                    }
                }
            }
        }
        Ok(())
    }
}

// An assertion can name an error only via its message. Use words from a
// diagnostic immediately following an exact example as lexical clues. Never
// treat them as resolved edges or admit additional files based on strings.
fn diagnostic_words(input: &str, check: &str, query: &str) -> Option<HashSet<String>> {
    if !supplement::assertion(check) || !continuity::matches_input(input, query) {
        return None;
    }
    let message = check.split_once('"')?.1.split_once('"')?.0;
    let words = supplement::words(message);
    (words.len() >= 3).then_some(words)
}

fn diagnostic_variant<'a>(line: &'a str, clues: &HashSet<String>) -> Option<&'a str> {
    let code = line.trim_start();
    if !code.starts_with("return Err(") && !code.starts_with("Err(") {
        return None;
    }
    code.split("::").skip(1).find_map(|part| {
        let name = part.split(|c: char| !c.is_ascii_alphanumeric()).next()?;
        let terms = crate::search::terms(name);
        let mut words = terms.split_whitespace();
        (words.clone().count() >= 2 && words.all(|w| clues.contains(w))).then_some(name)
    })
}

impl Plan {
    pub(super) fn diagnostics(&mut self, query: &str) {
        let mut clues = Vec::new();
        let mut bytes = 1024 * 1024usize;
        for f in self
            .files
            .iter()
            .take(16)
            .filter(|f| f.path.ends_with(".rs"))
        {
            for pair in f.lines.windows(2) {
                bytes = bytes.saturating_sub(pair[1].len() + 1);
                if bytes == 0 || clues.len() >= 4 {
                    break;
                }
                if pair[0].len() <= 512
                    && pair[1].len() <= 512
                    && !pair[0].trim_start().starts_with("//")
                    && let Some(words) = diagnostic_words(&pair[0], &pair[1], query)
                {
                    clues.push(words);
                }
            }
        }
        if clues.is_empty() {
            return;
        }
        let mut hits = Vec::new();
        let mut bytes = 1024 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(16) {
            if !f.path.ends_with(".rs") || supplement::test_file(&f.path) {
                continue;
            }
            for (i, line) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(line.len() + 1);
                if bytes == 0 || hits.len() >= 6 {
                    break;
                }
                if line.len() <= 512
                    && let Some(name) = clues
                        .iter()
                        .find_map(|words| diagnostic_variant(line, words))
                {
                    hits.push((file, i + 1, name.to_owned()));
                }
            }
        }
        for (file, n, symbol) in hits {
            let seed = Seed {
                file,
                start: n,
                end: n,
                symbol,
                role: Role::Use,
                origin: Origin::Companion,
                confidence: 0.7,
                score: 144.,
            };
            self.offer(&seed, n.saturating_sub(5).max(1), n + 1, seed.score);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn match_an_asserted_diagnostic_only_after_the_exact_input() {
        let setup = r#"let err = parse("input.*.1");"#;
        let check = r#"assert_eq!("missing parent directory for entry", err.message());"#;
        assert!(diagnostic_words(setup, check, "test input.*.10").is_none());
        assert!(diagnostic_words(setup, "log(error);", "test input.*.1").is_none());
        let words = diagnostic_words(setup, check, "test input.*.1").unwrap();
        assert_eq!(
            diagnostic_variant("return Err(Problem::MissingParentDirectory);", &words),
            Some("MissingParentDirectory")
        );
        for unrelated in [
            "return Err(Problem::Missing);",
            "return Err(Problem::MissingParentFile);",
            "// Err(Problem::MissingParentDirectory)",
        ] {
            assert_eq!(diagnostic_variant(unrelated, &words), None);
        }
    }

    #[test]
    fn trace_only_verified_receivers_and_forwarding_calls() -> Result<()> {
        trace("test sample.dat", "check", "accept(path)")
    }

    #[test]
    fn follow_named_api_into_a_nested_delegate() -> Result<()> {
        trace(
            "test check_input",
            "check_input",
            "match accept(path) { v => v }",
        )
    }

    fn trace(query: &str, method: &str, statement: &str) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        for (path, body) in [
            (
                "lib.rs",
                "mod service; mod engine; mod other;
use crate::service::Client;
#[test]
fn smoke() {
    let client = Client {};
    assert!(client.check(\"sample.dat\"));
}",
            ),
            (
                "service.rs",
                "use crate::engine::accept;
pub struct Client {}
impl Client {
    pub fn check(&self, path: &str) -> bool {
        accept(path)
    }
}",
            ),
            (
                "engine.rs",
                "pub fn accept(path: &str) -> bool {
    path.ends_with(\".dat\")
}",
            ),
            (
                "other.rs",
                "struct Unrelated; impl Unrelated { fn check(&self, _: &str) -> bool { false } }",
            ),
        ] {
            fs::write(
                root.join(path),
                body.replace("check(", &format!("{method}("))
                    .replace("accept(path)", statement),
            )?;
        }
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let project = root.to_str().unwrap();
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let mut allowed = visible(project)?;
        let trace = |allowed: &HashSet<String>| -> Result<Plan> {
            let mut p = Plan {
                head: None,
                id: "test".into(),
                project: project.into(),
                files: vec![],
                items: vec![],
                trace_items: vec![],
                limit: 4,
                semantic: false,
                offline: false,
            };
            p.file(allowed, "lib.rs", None)?;
            p.assertion_paths_until(
                &index,
                allowed,
                query,
                Instant::now() + Duration::from_secs(5),
            )?;
            Ok(p)
        };
        let p = trace(&allowed)?;
        let paths = |p: &Plan| p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&p), ["lib.rs", "service.rs", "engine.rs"]);
        let page = p.page(Budget::new(Some(512), Some(1536))?, &p.order())?;
        let json = serde_json::to_string(&page)?;
        assert!(json.len() <= 1536 && token_count(&json) <= 512);
        assert!(
            json.contains("client.check")
                && json.contains("accept(path)")
                && json.contains("ends_with")
        );
        allowed.remove("engine.rs");
        assert_eq!(paths(&trace(&allowed)?), ["lib.rs", "service.rs"]);
        allowed.insert("engine.rs".into());
        db.execute(
            "UPDATE code_call SET confidence=0.2 WHERE name='accept'",
            [],
        )?;
        assert_eq!(paths(&trace(&allowed)?), ["lib.rs", "service.rs"]);
        fs::write(root.join("service.rs"), "fn stale() {}")?;
        assert!(trace(&allowed)?.items.is_empty());
        Ok(())
    }

    #[test]
    fn distinguish_assertions_from_general_predicates() {
        assert!(!focus::test_intent("which predicate controls the branch?"));
        assert!(!focus::test_intent("which predicate for a.txt?"));
        assert!(focus::test_intent(
            "which test asserts the predicate for a.txt?"
        ));
        assert!(focus::test_intent("给出实际测试断言"));
    }

    #[test]
    fn recognize_qualified_debug_and_delimited_assertions() {
        for line in [
            "assert!(client.check(\"sample.dat\"));",
            "std::assert!(client.check(\"sample.dat\"));",
            "core::assert_eq!(left(), right());",
            "debug_assert!(ready());",
            "debug_assert_eq![left(), right()];",
            "assert!{check()};",
        ] {
            assert!(supplement::assertion(line), "{line}");
        }
        assert!(!supplement::assertion("client.check(\"sample.dat\");"));
        let lines = ["assert!(", "    client.check(input)", ");"].map(str::to_owned);
        assert!(supplement::assertion_covers(&lines, 1));
        assert!(supplement::assertion_covers(&lines, 2));
        assert!(!supplement::assertion_covers(&lines, 3));
    }

    #[test]
    fn trace_multiline_and_qualified_assertion_operands() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        for (path, body) in [
            (
                "lib.rs",
                "mod service;
use crate::service::Client;
#[test]
fn smoke() {
    let client = Client {};
    let input = \"sample.dat\";
    std::assert!(
        client.check(input)
    );
}",
            ),
            (
                "service.rs",
                "pub struct Client {}
impl Client {
    pub fn check(&self, path: &str) -> bool {
        path.ends_with(\".dat\")
    }
}",
            ),
        ] {
            fs::write(root.join(path), body)?;
        }
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let project = root.to_str().unwrap();
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let allowed = visible(project)?;
        let mut p = Plan {
            head: None,
            id: "test".into(),
            project: project.into(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: 4,
            semantic: false,
            offline: false,
        };
        p.file(&allowed, "lib.rs", None)?;
        let query = "test sample.dat";
        p.assertion_paths_until(&index, &allowed, query, Instant::now())?;
        assert!(p.items.is_empty());
        assert_eq!(p.files.len(), 1);
        p.assertion_paths_until(
            &index,
            &allowed,
            query,
            Instant::now() + Duration::from_secs(5),
        )?;
        let paths = p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths, ["lib.rs", "service.rs"]);
        Ok(())
    }
}
