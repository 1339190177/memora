//! Query-aware augmentation for tasks and test queries. Search verified lines for rare query identifiers,
//! paired field reads/writes and tests near concrete literals.
use super::{candidates::Seed, *};

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 3 && s.len() <= 96)
}

fn stem(word: &str) -> &str {
    if word.len() > 4 && !word.ends_with("ss") {
        word.strip_suffix('s').unwrap_or(word)
    } else {
        word
    }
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
    pub(super) fn focus(&mut self, q: &str) {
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
        let mut signals = Vec::new();
        let mut counts = HashMap::<String, usize>::new();
        let mut budget = 2 * 1024 * 1024usize;
        if !terms.is_empty() {
            self.flows(|word| {
                let parts = word.split('_').filter(|s| terms.contains(stem(s))).count();
                parts * 3 + usize::from(terms.contains(stem(word))) * 2
            });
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
                    if parts == 0 && !direct {
                        continue;
                    }
                    if found.iter().any(|(w, _)| w == word) {
                        continue;
                    }
                    let boost = if direct && word.contains('_') {
                        6.
                    } else if direct {
                        1.6
                    } else {
                        parts as f32
                    };
                    *counts.entry(word.to_owned()).or_default() += 1;
                    found.push((word.to_owned(), boost));
                }
                let literal = literals.iter().any(|w| l.contains(w));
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
            // Imports often repeat a high-IDF name without explaining its behavior.
            let import = line.starts_with("import ")
                || line.starts_with("use ")
                || line.starts_with("from ");
            let score =
                57. + (score * 41.).min(94.) + hint - if import && !literal { 18. } else { 0. };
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
