//! Query-aware augmentation for tasks and test queries. Search verified lines for rare query identifiers,
//! paired field reads/writes and tests near concrete literals.
use super::{candidates::Seed, *};

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 3 && s.len() <= 96)
}

fn stem(word: &str) -> &str {
    match word {
        "directory" | "directories" => "dir",
        "ancestor" | "ancestors" => "parent",
        "vcs" | "repository" => "git",
        "excluding" | "excludes" => "exclude",
        "configuration" => "config",
        "following" => "follow",
        "folding" => "insensitive",
        "gitignore" => "ignore",
        "matching" | "matcher" => "match",
        "filtering" | "filters" => "filter",
        "whitelisted" => "whitelist",
        "tests" | "testing" => "test",
        "requires" | "requiring" => "require",
        "maximum" => "max",
        "reverse" | "reversed" | "reversal" => "rev",
        "negated" | "negation" => "negate",
        _ if word.len() > 4 && !word.ends_with("ss") => word.strip_suffix('s').unwrap_or(word),
        _ => word,
    }
}

fn step(q: &str) -> Option<usize> {
    let text = q.to_lowercase();
    ["step ", "第"]
        .into_iter()
        .find_map(|prefix| {
            text.split_once(prefix)?
                .1
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .filter(|n| (1..=24).contains(n))
}

// A predicate alone may just be a branch in production code. Require
// a test cue or an example input before enabling the heavier compact pass.
pub(super) fn compact_tests(lower: &str) -> bool {
    supplement::wants_tests(lower)
        || lower.contains("assert")
        || (lower.contains("predicate") || lower.contains("谓词"))
            && lower.split_whitespace().any(|word| {
                word.trim_matches(|c: char| !c.is_alphanumeric())
                    .contains(['.', '/'])
            })
}

pub(super) fn test_intent(lower: &str) -> bool {
    supplement::wants_tests(lower)
        || lower.contains("assert")
        || lower.contains("predicate")
        || lower.contains("谓词")
}

pub(super) fn query_terms(lower: &str) -> HashSet<&str> {
    words(lower)
        .map(stem)
        .filter(|s| {
            !matches!(
                *s,
                "the"
                    | "for"
                    | "give"
                    | "then"
                    | "and"
                    | "what"
                    | "are"
                    | "why"
                    | "with"
                    | "where"
                    | "which"
                    | "does"
                    | "when"
                    | "how"
                    | "from"
                    | "each"
                    | "field"
                    | "method"
                    | "value"
                    | "call"
                    | "option"
                    | "name"
                    | "argument"
                    | "builder"
                    | "test"
                    | "assert"
                    | "used"
                    | "step"
                    | "its"
                    | "return"
                    | "this"
                    | "type_of"
                    | "that"
                    | "repeat"
            )
        })
        .take(48)
        .collect::<HashSet<_>>()
}

impl Plan {
    pub(super) fn focus(&mut self, q: &str, descriptive: bool) {
        let lower = q.to_ascii_lowercase();
        let terms = query_terms(&lower);
        let tests = test_intent(&lower);
        let literals = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || "_./-*".contains(c)))
            .filter(|t| t.len() >= 4 && t.contains('.') && !t.ends_with('.'))
            .take(6)
            .collect::<Vec<_>>();
        if tests {
            self.test_pairs(&lower, &literals, |name| terms.contains(stem(name)));
        }
        let execution = [
            "async",
            "await",
            "schedule",
            "scheduler",
            "runtime",
            "trigger",
            "dispatch",
            "commit",
            "callback",
            "render",
            "state",
            "blocking",
            "cancel",
            "send",
            "notify",
            "invoke",
            "execute",
            "flush",
            "load",
            "fetch",
            "update",
            "create",
            "cache",
        ]
        .iter()
        .any(|word| terms.contains(word));
        let fifo = terms.contains("fifo") || terms.contains("dequeue");
        let mut signals = Vec::new();
        let mut counts = HashMap::<String, usize>::new();
        let mut budget = 2 * 1024 * 1024usize;
        let ordinal = step(q);
        let mut reached = HashSet::new();
        // Use ordinal hints only when a query actually names a fluent chain.
        if let Some(n) = ordinal {
            for f in self.files.iter().take(12) {
                for (i, line) in f.lines.iter().take(8192).enumerate() {
                    if line
                        .split_once("fn ")
                        .and_then(|(_, s)| s.split_once('('))
                        .is_some_and(|(name, _)| {
                            terms.contains(stem(name))
                                || (name.contains('_')
                                    && name.split('_').all(|part| terms.contains(stem(part))))
                        })
                    {
                        let mut calls = f.lines[i + 1..]
                            .iter()
                            .take(32)
                            .take_while(|s| s.trim() != "}")
                            .filter_map(|s| {
                                s.split_once('.')?.1.split_once('(').map(|v| v.0.trim())
                            });
                        if let Some(name) = calls.nth(n - 1).filter(|s| {
                            s.len() >= 3
                                && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        }) {
                            reached.insert(name.to_lowercase());
                        }
                    }
                }
            }
        }
        if ordinal.is_some()
            || [
                "config", "builder", "option", "stored", "default", "delegate", "setting",
                "forward", "赋值", "转发", "委托", "配置", "默认", "存储", "选项",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            self.flows(
                |word| {
                    let parts = word.split('_').filter(|s| terms.contains(stem(s))).count();
                    parts * 3 + usize::from(terms.contains(stem(word))) * 2
                },
                &reached,
            );
        }
        for (file, f) in self.files.iter().enumerate().take(32) {
            let mut test = supplement::test_file(&f.path);
            for (i, line) in f.lines.iter().enumerate() {
                budget = budget.saturating_sub(line.len() + 1);
                if budget == 0 {
                    break;
                }
                let line = line.trim();
                if line.len() > 512 || line.is_empty() {
                    continue;
                }
                if line.starts_with("#[test]")
                    || line.starts_with("mod tests {")
                    || line.starts_with("@Test")
                {
                    test = true;
                }
                let l = line.to_ascii_lowercase();
                let mut found = Vec::new();
                // Match compound names in either camelCase or snake_case.
                if line.bytes().any(|b| b.is_ascii_uppercase()) {
                    for word in words(line).filter(|w| w.bytes().any(|b| b.is_ascii_uppercase())) {
                        let parts = crate::search::terms(word);
                        let count = parts
                            .split_whitespace()
                            .filter(|part| terms.contains(stem(part)))
                            .count();
                        if count > 0 && parts.split_whitespace().count() > 1 {
                            let key = word.to_ascii_lowercase();
                            if terms.contains(key.as_str()) {
                                continue;
                            }
                            *counts.entry(key.clone()).or_default() += 1;
                            found.push((key, count as f32));
                        }
                    }
                }
                for word in words(&l) {
                    let parts = word
                        .split('_')
                        .map(stem)
                        .filter(|w| terms.contains(*w))
                        .count();
                    let direct = terms.contains(stem(word));
                    if parts == 0 && !direct && !reached.contains(word) {
                        continue;
                    }
                    if found.iter().any(|(w, _)| w == word) {
                        continue;
                    }
                    let boost = if reached.contains(word) {
                        12.
                    } else if direct && word.contains('_') {
                        6.
                    } else if direct {
                        1.6
                    } else {
                        parts as f32
                    };
                    *counts.entry(word.to_owned()).or_default() += 1;
                    found.push((word.to_owned(), boost));
                }
                let literal = literals.iter().any(|w| l.contains(w))
                    || fifo
                        && [".pop(0)", ".popleft(", ".pop_front(", ".shift("]
                            .iter()
                            .any(|call| l.contains(call));
                if !found.is_empty() || literal {
                    signals.push((file, i, test, literal, found));
                }
            }
        }
        let mut ranked = Vec::new();
        for (file, i, test, literal, found) in signals {
            let f = &self.files[file];
            let line = f.lines[i].trim();
            let mut best = 0f32;
            let mut name = String::new();
            let mut score = 0.;
            for (word, boost) in found {
                let weight = boost / (counts[&word] as f32 + 2.).ln();
                score += weight;
                if weight > best {
                    best = weight;
                    name = word;
                }
            }
            let comment = line.starts_with("//") || line.starts_with('#') || line.starts_with('*');
            let role = if test || supplement::assertion_covers(&f.lines, i + 1) {
                Role::Test
            } else if line.contains("fn ") || line.starts_with("def ") || line.contains("function ")
            {
                Role::Definition
            } else if line.contains(" = ") || line.contains(": ") {
                Role::Write
            } else if line.contains('(') {
                Role::Call
            } else {
                Role::Read
            };
            let hint = if literal { 65. } else { 0. }
                + if test && tests {
                    12.
                } else if test {
                    -33.
                } else {
                    0.
                }
                + if comment { -20. } else { 0. };
            // Conditions and calls that actually use the requested name carry
            // more information than nearby imports or repeated type signatures.
            let operation = if !execution {
                0.
            } else if line.starts_with("import ") || line.starts_with("use ") {
                -18.
            } else if !test
                && !comment
                && (line.contains(".await")
                    || line.contains(" = ")
                        && (line.contains('(')
                            || line.contains(" = true")
                            || line.contains(" = false"))
                    || line.contains('(') && (line.contains("null") || line.contains("None")))
            {
                12.
            } else {
                0.
            };
            let learned = if descriptive && !literal {
                intent::adjustment(line, &terms)
            } else {
                0.
            };
            let score = 57. + (score * 41.).min(94.) + hint + operation + learned;
            ranked.push(Seed {
                file,
                start: i + 1,
                end: i + 1,
                role,
                symbol: name,
                score,
                origin: Origin::Companion,
                confidence: 1.,
            });
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut counts = HashMap::new();
        for seed in ranked
            .iter()
            .filter(|s| {
                let n = counts.entry((s.file, &s.symbol, s.role)).or_insert(0);
                *n += 1;
                *n <= 6
            })
            .take(96)
        {
            let n = seed.start;
            self.offer(seed, n, n, seed.score);
            let (left, right) = match seed.role {
                Role::Definition => (0, 8),
                Role::Test => (5, 7),
                _ => (1, 2),
            };
            self.offer(
                seed,
                n.saturating_sub(left).max(1),
                n + right,
                seed.score - 9.,
            );
        }
    }
}
