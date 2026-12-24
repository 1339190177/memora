//! Recover concrete statements when field accesses or test macros have no
//! graph edge. Only scan files that have already passed Plan::file checks.
use super::{candidates::Seed, *};
use std::collections::BTreeMap;

#[derive(Default)]
struct Chain {
    calls: Vec<(usize, usize)>,
    writes: Vec<(usize, usize)>,
    reads: Vec<(usize, usize)>,
    defaults: Vec<(usize, usize)>,
    definitions: Vec<(usize, usize)>,
    tests: Vec<(usize, usize)>,
}

fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 4 && w.len() <= 80)
}

fn calls(s: &str) -> impl Iterator<Item = &str> {
    s.match_indices('(').filter_map(|(i, _)| {
        let before = s[..i].trim_end();
        let name = before
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()?;
        (name.len() >= 4
            && name.len() <= 80
            && !matches!(
                name,
                "unwrap" | "expect" | "assert" | "clone" | "into" | "from" | "Some" | "Ok"
            ))
        .then_some(name)
    })
}

fn literal(line: &str, query: &str) -> bool {
    line.split('"')
        .skip(1)
        .step_by(2)
        .any(|s| s.len() >= 3 && query.contains(&s.to_ascii_lowercase()))
}

impl Chain {
    fn record(&mut self, line: &str, name: &str, pos: (usize, usize), assertion: bool) {
        if assertion {
            self.tests.push(pos);
            return;
        }
        let Some((prefix, suffix)) = line.match_indices(name).find_map(|(i, _)| {
            let prefix = &line[..i];
            let suffix = &line[i + name.len()..];
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            (!prefix.ends_with(is_word) && !suffix.starts_with(is_word)).then_some((prefix, suffix))
        }) else {
            return;
        };
        if prefix.ends_with("fn ") || prefix.ends_with("def ") || prefix.ends_with("function ") {
            self.definitions.push(pos);
        } else if prefix.ends_with('.') && suffix.starts_with('(') {
            self.calls.push(pos);
        } else if prefix.ends_with('.') && suffix.trim_start().starts_with("= ") {
            self.writes.push(pos);
        } else if prefix.is_empty()
            && (suffix.starts_with(": true") || suffix.starts_with(": false"))
        {
            self.defaults.push(pos);
        } else if prefix.ends_with('.') || prefix.ends_with("::") {
            self.reads.push(pos);
        }
    }
}

impl Plan {
    fn find_chains<'a>(
        &self,
        anchors: &HashMap<&'a str, f32>,
        tests: bool,
    ) -> BTreeMap<&'a str, Chain> {
        let mut found = BTreeMap::new();
        let mut budget = 512 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(12) {
            let test_file = supplement::test_file(&f.path);
            for (j, text) in f.lines.iter().enumerate() {
                budget = budget.saturating_sub(text.len() + 1);
                if budget == 0 {
                    break;
                }
                let line = text.trim();
                if line.len() > 512 || line.starts_with("//") || line.starts_with('#') {
                    continue;
                }
                let assertion = supplement::assertion(line);
                if (test_file || assertion) && !(tests && assertion) {
                    continue;
                }
                let mut seen = [""; 6];
                for (idx, name) in tokens(line)
                    .filter_map(|w| anchors.get_key_value(w).map(|(&name, _)| name))
                    .take(6)
                    .enumerate()
                {
                    if seen.contains(&name) {
                        continue;
                    }
                    seen[idx] = name;
                    let chain: &mut Chain = found.entry(name).or_default();
                    chain.record(line, name, (file, j + 1), assertion);
                }
            }
        }
        found
    }

    pub(super) fn chains(&mut self, seeds: &[Seed], query: &str, tests: bool) {
        let mut anchors = HashMap::new();
        let mut pivots = HashSet::new();
        let mut candidates = vec![];
        for (rank, seed) in seeds
            .iter()
            .filter(|s| s.origin == Origin::Search)
            .take(24)
            .enumerate()
        {
            let score = 105. - rank as f32 * 1.6;
            if (4..=80).contains(&seed.symbol.len()) {
                anchors.entry(seed.symbol.as_str()).or_insert(score);
            }
            let lines = &self.files[seed.file].lines;
            let Some(block) = lines.get(seed.start.saturating_sub(1)..seed.end.min(lines.len()))
            else {
                continue;
            };
            if tests
                && rank < 12
                && block.len() <= 32
                && block
                    .iter()
                    .any(|l| supplement::assertion(l) && literal(l, query))
            {
                candidates.push(Seed {
                    score: 112. - rank as f32,
                    role: Role::Test,
                    symbol: seed.symbol.clone(),
                    ..*seed
                });
            }
            for line in block
                .iter()
                .take(24)
                .map(|l| l.trim())
                .filter(|l| l.len() <= 512)
            {
                let assert = tests && supplement::assertion(line);
                let chain = rank < 5 && (line.starts_with("self.") || line.starts_with('.'));
                if assert || chain {
                    if assert {
                        pivots.extend(calls(line).take(2).map(|name| (name, seed.file)));
                    }
                    for name in calls(line).take(4) {
                        let weight = if assert {
                            99. - rank as f32
                        } else {
                            score - 8.
                        };
                        anchors
                            .entry(name)
                            .and_modify(|v| *v = v.max(weight))
                            .or_insert(weight);
                    }
                }
            }
        }
        let found = self.find_chains(&anchors, tests);
        for (name, c) in found {
            let score = anchors[name];
            if !tests && c.calls.is_empty() {
                continue;
            }
            let mut add = |(file, start), role, end, score| {
                candidates.push(Seed {
                    file,
                    start,
                    end,
                    symbol: name.into(),
                    role,
                    origin: Origin::Companion,
                    confidence: 0.8,
                    score,
                });
            };
            for &(file, n) in c.writes.iter().take(2) {
                let Some(&call) = c
                    .calls
                    .iter()
                    .filter(|&&(other, _)| other != file)
                    .max_by_key(|&&(other, k)| {
                        let line = self.files[other].lines[k - 1].trim();
                        (
                            line.starts_with("self.") || line.starts_with("this."),
                            line.matches('.').count() > 1,
                            std::cmp::Reverse(k),
                        )
                    })
                else {
                    continue;
                };
                add(call, Role::Call, call.1, score);
                add((file, n), Role::Write, n, score);
                for &pos in c.defaults.iter().filter(|p| p.0 == file).take(1) {
                    add(pos, Role::Definition, pos.1, score - 2.);
                }
                for &pos in c.reads.iter().filter(|p| p.0 == file).take(4) {
                    add(pos, Role::Read, pos.1, score - 3.);
                }
            }
            // Short delegating accessors often consist only of a field
            // read. Pair their body with the actual forwarding expression.
            for &(file, n) in c.definitions.iter().take(6) {
                let lines = &self.files[file].lines;
                if let Some(body) = lines.get(n)
                    && body.trim().strip_prefix("self.") == Some(name)
                    && let Some(&pos) = c.calls.iter().find(|&&(other, k)| {
                        other != file && self.files[other].lines[k - 1].trim().starts_with("self.")
                    })
                {
                    add(pos, Role::Call, pos.1, score);
                    add((file, n), Role::Read, n + 1, score);
                }
            }
            if !tests {
                continue;
            }
            for &(file, n) in c.tests.iter().take(24) {
                if literal(&self.files[file].lines[n - 1], query) {
                    add((file, n), Role::Test, n, 102.);
                }
            }
            for &pos in c.definitions.iter().take(6) {
                // A separate test file may reach a unique definition. Avoid
                // choosing among unrelated methods with the same name.
                let local = pivots.contains(&(name, pos.0));
                let unique = c.definitions.len() == 1
                    && c.tests
                        .iter()
                        .any(|&(file, _)| pivots.contains(&(name, file)));
                if !local && !unique {
                    continue;
                }
                let lines = &self.files[pos.0].lines;
                let indent = lines[pos.1 - 1].len() - lines[pos.1 - 1].trim_start().len();
                let len = lines[pos.1..]
                    .iter()
                    .take(22)
                    .position(|l| l.trim() == "}" && l.len() - l.trim_start().len() == indent)
                    .map_or(12, |i| i + 2);
                add(
                    pos,
                    Role::Definition,
                    pos.1 + len - 1,
                    if local { score + 9. } else { score - 4. },
                );
            }
            let defined_in = c.definitions.iter().map(|d| d.0).collect::<HashSet<_>>();
            for &pos in c.calls.iter().filter(|p| defined_in.contains(&p.0)).take(4) {
                let line = &self.files[pos.0].lines[pos.1 - 1];
                if line.contains("if ") || line.contains("return ") {
                    add(pos, Role::Call, pos.1, score - 4.);
                }
            }
        }
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        for seed in candidates.iter().take(48) {
            self.offer(seed, seed.start, seed.end, seed.score);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(files: &[(&str, &str)]) -> Plan {
        Plan {
            head: None,
            id: "test".into(),
            project: ".".into(),
            limit: 2,
            semantic: false,
            offline: false,
            items: vec![],
            trace_items: vec![],
            files: files
                .iter()
                .map(|(path, src)| File {
                    path: path.to_string(),
                    hash: digest(src),
                    lines: src.lines().map(str::to_owned).collect(),
                })
                .collect(),
        }
    }

    fn seed(symbol: &str, start: usize, end: usize) -> Seed {
        Seed {
            file: 0,
            start,
            end,
            symbol: symbol.into(),
            origin: Origin::Search,
            score: 100.,
            confidence: 1.,
            role: Role::Definition,
        }
    }

    #[test]
    fn prefer_forwarding_over_a_chained_call_and_ignore_longer_names() {
        let mut p = plan(&[
            ("src/api.rs", ".silent(true)\nself.config.silent(flag);"),
            (
                "src/config.rs",
                "silent: false,\nself.opts.silent = flag;\nif self.opts.silent {\nif self.opts.silently {",
            ),
            ("tests/mock.rs", "mock.silent(false);"),
        ]);
        p.chains(&[seed("silent", 1, 2)], "trace silent flag", false);
        let order = p.order();
        assert_eq!(order.len(), 4);
        for pair in [(0, 2), (1, 1), (1, 2), (1, 3)] {
            assert!(order.contains(&pair));
        }
    }

    #[test]
    fn external_test_links_only_an_unambiguous_definition() {
        let mut p = plan(&[
            ("tests/smoke.rs", "assert!(api.accepts(42));"),
            ("src/api.rs", "fn accepts(n: u8) -> bool {\n    n > 1\n}"),
        ]);
        p.chains(&[seed("smoke", 1, 1)], "test accepts", true);
        assert!(p.order().contains(&(1, 2)));
        p.items.clear();
        p.files.push(File {
            path: "src/other.rs".into(),
            hash: "other".into(),
            lines: vec!["fn accepts() {}".into()],
        });
        p.chains(&[seed("smoke", 1, 1)], "test accepts", true);
        assert!(p.items.is_empty());
    }

    #[test]
    fn inline_assertion_keeps_setup_and_implementation_after_inner_branch() {
        let mut p = plan(&[
            (
                "src/lib.rs",
                "fn accepts(&self) {\n    if self.skip {\n        return;\n    }\n    self.run()\n}\nfn smoke() {\n    let cfg = setup();\n    assert!(cfg.accepts(\"输入.rs\"));\n}",
            ),
            ("src/unrelated.rs", "fn accepts() {}"),
        ]);
        let seeds = [seed("smoke", 7, 10)];
        p.chains(&seeds, "测试 输入.rs", false);
        assert!(p.items.is_empty());
        p.chains(&seeds, "测试 输入.rs", true);
        let order = p.order();
        assert_eq!(order.len(), 10);
        assert!(order.iter().all(|(file, _)| *file == 0));
    }
}
