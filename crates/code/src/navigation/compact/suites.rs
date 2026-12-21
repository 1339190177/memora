//! Keep the original search ranking competitive with line-level hints.
//! Bound each scan to already verified test files, and avoid treating a
//! neighboring test's assertions as part of the matched example.
use super::{candidates::Seed, *};

fn title(line: &str) -> Option<&str> {
    let s = line.trim_start();
    if let Some(test) = s.strip_prefix("test(").or_else(|| s.strip_prefix("it(")) {
        let (title, _) = test.split_once(',')?;
        return Some(title);
    }
    s.strip_prefix("def test_")
        .or_else(|| s.strip_prefix("func Test"))?
        .split_once('(')
        .map(|p| p.0)
}

fn end(lines: &[String], start: usize) -> Option<usize> {
    let header = &lines[start];
    let indent = header.len() - header.trim_start().len();
    let python = header.trim_start().starts_with("def ");
    for (i, line) in lines.iter().enumerate().skip(start + 1).take(96) {
        if line.trim().is_empty() || line.len() - line.trim_start().len() > indent {
            continue;
        }
        if python {
            return Some(i);
        }
        if matches!(line.trim(), "}" | "});" | "})") {
            return Some(i + 1);
        }
        if title(line).is_some() {
            return None;
        }
    }
    (python && lines.len() - start <= 96).then_some(lines.len())
}

impl Plan {
    pub(super) fn focus_tests(&mut self, query: &str) {
        let first = self.items.len();
        self.focus(query, false);
        let lower = query.to_ascii_lowercase();
        let mut suites = vec![];
        let mut bytes = 1024 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(24) {
            if !supplement::test_file(&f.path) {
                continue;
            }
            for (i, line) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(line.len() + 1);
                if bytes == 0 {
                    break;
                }
                let Some(name) = title(line) else { continue };
                let Some(stop) = end(&f.lines, i) else {
                    continue;
                };
                let body = &f.lines[i..stop];
                if body.iter().any(|s| s.len() > 512) {
                    continue;
                }
                let named = crate::search::terms(name)
                    .split_whitespace()
                    .filter(|t| t.len() >= 4 && lower.contains(t))
                    .take(4)
                    .count();
                let inputs = body
                    .iter()
                    .skip(1)
                    .filter(|s| continuity::matches_input(s, &lower))
                    .take(3)
                    .count();
                let key = name.to_ascii_lowercase();
                let exact = key.len() >= 4 && lower.contains(&key);
                if named == 0 && inputs == 0 && !exact {
                    continue;
                }
                let score = named * 2 + inputs * 3 + usize::from(exact) * 5;
                suites.push((std::cmp::Reverse(score), file, i, stop));
            }
        }
        if suites.is_empty() {
            return;
        }
        // Broad properties can match dozens of unrelated files. Give the
        // original high-ranked files priority over such secondary matches.
        for e in &mut self.items[first..] {
            e.score = e.score.min(155.) - if e.file < 4 { 45. } else { 85. };
        }
        suites.sort_unstable();
        for (_, file, start, stop) in suites.into_iter().take(2) {
            let seed = Seed {
                file,
                start: start + 1,
                end: stop,
                role: Role::Test,
                origin: Origin::Companion,
                score: 145.,
                confidence: 1.,
                symbol: String::new(),
            };
            self.offer(&seed, seed.start, seed.end, seed.score);
            let f = &self.files[file];
            if let Some(base) = f.path.strip_suffix("_test.go") {
                let path = format!("{base}.go");
                if let Some((file, src)) = self
                    .files
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.path == path)
                    .filter(|(_, src)| src.lines.len() <= 96)
                {
                    let seed = Seed {
                        file,
                        role: Role::Definition,
                        ..seed
                    };
                    self.offer(&seed, 1, src.lines.len(), 135.);
                }
            }
        }
    }
}
