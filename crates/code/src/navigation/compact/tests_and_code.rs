//! Pair assertions with implementations called by the matching test block.
//! Link only identifiers, never paths or comments supplied by a test.
use super::{candidates::Seed, *};

fn declaration(line: &str) -> Option<&str> {
    let s = line.trim();
    let rest = if let Some((_, name)) = s.split_once("fn ") {
        name
    } else {
        s.strip_prefix("def ")
            .or_else(|| s.strip_prefix("function "))?
    };
    let name = rest
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()?;
    (name.len() >= 3).then_some(name)
}

impl Plan {
    pub(super) fn test_pairs(
        &mut self,
        query: &str,
        literals: &[&str],
        matches: impl Fn(&str) -> bool,
    ) {
        let mut suites = Vec::new();
        let mut defs = Vec::new();
        let mut bytes = 1024 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(16) {
            let mut module = supplement::test_file(&f.path);
            let mut marked = false;
            let path_matches = Path::new(&f.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(&matches);
            for (i, l) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(l.len() + 1);
                if bytes == 0 {
                    break;
                }
                let line = l.trim();
                if line.starts_with("mod tests {") {
                    module = true;
                }
                if line.starts_with("#[test]") || line.starts_with("@Test") {
                    marked = true;
                }
                let Some(name) = declaration(line) else {
                    continue;
                };
                if !(module || marked || name.starts_with("test_")) {
                    defs.push((file, i, name.to_owned(), path_matches));
                    continue;
                }
                marked = false;
                let indent = l.len() - l.trim_start().len();
                let mut end = (i + 40).min(f.lines.len());
                let mut score = if path_matches { 3 } else { 0 };
                score += name.split('_').filter(|s| matches(s)).count() * 5;
                let mut assertions = false;
                let mut calls = HashSet::new();
                for (n, s) in f.lines.iter().enumerate().take(end).skip(i + 1) {
                    let line = s.trim();
                    if (line == "}" || declaration(line).is_some())
                        && s.len() - s.trim_start().len() <= indent
                    {
                        end = n;
                        break;
                    }
                    assertions |= supplement::assertion(line);
                    if literals
                        .iter()
                        .any(|x| line.to_ascii_lowercase().contains(x))
                    {
                        score += 10;
                    }
                    for (at, _) in line.match_indices('(') {
                        let method = line[..at]
                            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .next()
                            .unwrap_or("");
                        if method.len() >= 4
                            && !matches!(
                                method,
                                "unwrap"
                                    | "expect"
                                    | "assert"
                                    | "clone"
                                    | "from"
                                    | "into"
                                    | "default"
                                    | "build"
                            )
                        {
                            calls.insert(method.to_owned());
                        }
                    }
                }
                if score > 0 && assertions {
                    suites.push((score, file, i, end, name.to_owned(), calls));
                }
            }
        }
        suites.sort_by_key(|s| std::cmp::Reverse(s.0));
        let mut used = HashSet::new();
        for (rank, (_, file, start, end, symbol, calls)) in suites.into_iter().take(4).enumerate() {
            let score = 160. - rank as f32 * 10.;
            let seed = Seed {
                file,
                start: start + 1,
                end,
                symbol,
                origin: Origin::Companion,
                role: Role::Test,
                confidence: 1.,
                score,
            };
            self.offer(&seed, seed.start, seed.end, score);
            // A test may assert a getter while the behavior is determined by
            // the field's initializer. Keep those writes alongside the getter.
            let mut initializers = Vec::new();
            for (i, line) in self.files[file]
                .lines
                .iter()
                .enumerate()
                .take(start.min(8192))
            {
                if let Some((name, value)) = line.trim().split_once(':')
                    && calls.contains(name)
                    && matches!(
                        value.trim().trim_end_matches(','),
                        "true" | "false" | "None" | "null" | "0" | "nil"
                    )
                {
                    initializers.push((i + 1, name.to_owned()));
                    if initializers.len() == 8 {
                        break;
                    }
                }
            }
            for (n, symbol) in initializers {
                let write = Seed {
                    file,
                    start: n,
                    end: n,
                    symbol,
                    role: Role::Write,
                    origin: Origin::Companion,
                    confidence: 1.,
                    score: score - 4.,
                };
                self.offer(&write, n.saturating_sub(3).max(1), n + 1, write.score);
            }
            for &(other, i, ref name, path_matches) in &defs {
                if !calls.contains(name)
                    || (file != other && !path_matches && !query.contains(name))
                    || !used.insert((other, i))
                {
                    continue;
                }
                if used.len() > 12 {
                    break;
                }
                let f = &self.files[other];
                // A nested guard is not the end of the method. Use the
                // declaration indentation as a bounded fallback for source
                // files with an anonymous or unindexed test.
                let indent = f.lines[i].len() - f.lines[i].trim_start().len();
                let end = f
                    .lines
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .take(28)
                    .find(|(_, s)| {
                        (s.trim() == "}" || declaration(s).is_some())
                            && s.len() - s.trim_start().len() <= indent
                    })
                    .map_or(i + 25, |(n, _)| n + 1);
                let score = score - 6. + if other == file { 6. } else { 0. };
                let def = Seed {
                    file: other,
                    start: i + 1,
                    end,
                    symbol: name.clone(),
                    origin: Origin::Companion,
                    role: Role::Definition,
                    confidence: 1.,
                    score,
                };
                self.offer(&def, def.start, def.end, score);
            }
        }
    }
}
