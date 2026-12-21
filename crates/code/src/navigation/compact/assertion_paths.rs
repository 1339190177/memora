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
        let until = Instant::now() + Duration::from_millis(12);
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
                let mut score = overlap(&r.get::<_, String>(1)?, &terms) * 3;
                for line in &f.lines[start - 1..end] {
                    if line.len() > 512 || line.trim_start().starts_with("//") {
                        continue;
                    }
                    let check = supplement::assertion(line);
                    assertion |= check;
                    if literal(line, query) {
                        score += if check { 12 } else { 6 }
                    }
                }
                if assertion && score > 0 {
                    roots.push((score, file, start, end, r.get::<_, i64>(0)?))
                }
            }
        }
        roots.sort_by_key(|r| std::cmp::Reverse(r.0));
        let mut edges=index.db.prepare_cached(
            "SELECT c.line,c.receiver,c.confidence,s.id,s.name,s.first_line,s.last_line,f.path,f.digest
             FROM code_call c JOIN code_symbol s ON s.id=c.target JOIN code_file f ON s.file=f.id
             WHERE c.caller=? AND f.project=? AND c.confidence>=0.65 AND c.caller!=s.id
             ORDER BY c.line,c.col LIMIT 48")?;
        let mut queue = VecDeque::new();
        for (rank, (_, file, start, end, id)) in roots.into_iter().take(3).enumerate() {
            queue.push_back((id, file, start, end, rank, 0));
        }
        let mut visited = HashSet::new();
        let mut remaining = 10;
        let mut emitted = HashSet::new();
        while let Some((id, file, start, end, rank, depth)) = queue.pop_front() {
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
                let is_assert = supplement::assertion(site);
                let named = overlap(&name, &terms) > 0;
                let exact = literal(site, query);
                if depth == 0 && !is_assert && !named && !exact {
                    continue;
                }
                // Limit a second hop to forwarding code or a name in the question.
                if depth != 0
                    && !named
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
                    + if named { 11. } else { 0. }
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
                    queue.push_back((target, other, first, last, rank, 1));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn trace_only_verified_receivers_and_forwarding_calls() -> Result<()> {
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
        let mut allowed = visible(project)?;
        let trace = |allowed: &HashSet<String>| -> Result<Plan> {
            let mut p = Plan {
                head: None,
                id: "test".into(),
                project: project.into(),
                files: vec![],
                items: vec![],
                limit: 4,
                semantic: false,
                offline: false,
            };
            p.file(allowed, "lib.rs", None)?;
            p.assertion_paths(&index, allowed, "test sample.dat")?;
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
        assert!(!focus::compact_tests(
            "which predicate controls the branch?"
        ));
        assert!(focus::compact_tests("which predicate for a.txt?"));
        assert!(focus::compact_tests("给出实际测试断言"));
    }
}
