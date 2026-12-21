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
                if depth == 0 && !is_assert && !named && !literal(site, query) {
                    continue;
                }
                if !named && r.get::<_, String>(1)? == "*" && is_assert {
                    continue;
                }
                let target = r.get::<_, i64>(3)?;
                if visited.contains(&target) || !emitted.insert((id, target)) {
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
                let score =
                    138. - rank as f32 * 18. - depth as f32 * 28. + if named { 8. } else { 0. };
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
