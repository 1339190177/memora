//! Rerank existing candidates only. A guard, exception or sequence of calls
//! provides evidence for an implementation, not proof of runtime control flow.
use super::{CodeIndex, Query, Verified, first, language::Language, terms, verify};
use aho_corasick::AhoCorasick;
use anyhow::Result;
use rusqlite::params;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

// A named guard can locate a symbol. Other evidence corroborates a file.
// Within a class, compare actual coverage, preserving rank on ties.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Evidence {
    Absent,
    Failure(usize),
    Calls(usize),
    NamedGuard,
}

#[derive(Default)]
struct Order {
    tails: Vec<usize>,
    seen: HashSet<usize>,
    completed: usize,
}

impl Order {
    // Patience sorting on query positions. Each callee maps to one position,
    // so repeating a compound name cannot corroborate its own other terms.
    // Keep the smallest endpoint for each length, allowing a later retry.
    fn observe(&mut self, position: usize, receiver_seen: bool) {
        self.seen.insert(position);
        let i = self.tails.partition_point(|&end| end < position);
        if i == self.tails.len() {
            self.tails.push(position);
        } else {
            self.tails[i] = position;
        }
        if receiver_seen {
            self.completed = self.completed.max(i + 1);
        }
    }

    fn aligned(&self, request: &Request) -> bool {
        if self.completed != self.seen.len() {
            return false;
        }
        // A verified subsequence supplies one precedence relation per pair.
        // Compare supported pairs against unresolved pairs in the request.
        // For an explicit list, surrounding prose is not another operation.
        let expected = if request.list.is_disjoint(&self.seen) {
            request.words.len()
        } else {
            request.list.union(&self.seen).count()
        };
        let pairs = |n: usize| n * n.saturating_sub(1) / 2;
        let supported = pairs(self.completed);
        supported > 0 && supported >= pairs(expected) - supported
    }
}

struct Request {
    words: HashMap<String, usize>,
    identifiers: HashSet<String>,
    list: HashSet<usize>,
}

// A separator must have a query term on each side. Use the same learned
// conjunction tags as intent parsing. Do not infer action synonyms.
fn coordinated(line: &str, words: &HashMap<String, usize>) -> HashSet<usize> {
    let lower = line.to_ascii_lowercase();
    let mut rest = lower.as_str();
    let mut last = None;
    let mut joined = false;
    let mut list = HashSet::new();
    while !rest.is_empty() {
        let (n, tag) = super::intent::token(rest);
        let (word, tail) = rest.split_at(n);
        rest = tail;
        if word.trim().is_empty() {
            continue;
        }
        if tag == "cc" || matches!(word, "," | "、" | "，") {
            joined = true;
            continue;
        }
        let current = match tag {
            "neg" | "aux" | "adp" | "wh" | "wh-det" => None,
            _ => words.get(word).copied(),
        };
        if joined && let (Some(a), Some(b)) = (last, current) {
            list.extend([a, b]);
        }
        last = current;
        joined = false;
    }
    list
}

impl Request {
    #[cfg(test)]
    fn parse(task: &str) -> Option<Self> {
        Self::from_query(&Query::parse(task))
    }

    fn from_query(query: &Query<'_>) -> Option<Self> {
        // A question may follow context and may lack terminal punctuation.
        // Multiple independent lines without a focus are ambiguous.
        let mut lines = query.prose.lines().filter(|line| !line.trim().is_empty());
        let first = lines.next()?;
        let line = if lines.clone().next().is_none() {
            first
        } else {
            let mut questions = std::iter::once(first).chain(lines).filter(|line| {
                line.trim_end().ends_with(['?', '？'])
                    || query.question.is_some_and(|(i, _)| {
                        query
                            .prose
                            .substr_range(line)
                            .is_some_and(|range| range.contains(&i))
                    })
            });
            let line = questions.next()?;
            if questions.next().is_some() {
                return None;
            }
            line
        };
        let normalized = terms(line);
        let mut words = HashMap::new();
        for (i, word) in super::query_terms(&normalized).enumerate() {
            words.entry(word.to_owned()).or_insert(i);
        }
        let identifiers = line
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| super::intent::compound_identifier(s))
            .map(str::to_ascii_lowercase)
            .collect();
        let list = coordinated(line, &words);
        Some(Self {
            words,
            identifiers,
            list,
        })
    }

    fn matcher(&self) -> Option<AhoCorasick> {
        AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .build(self.words.keys())
            .ok()
    }

    // An admissible upper bound in the same order as Evidence. Each
    // call event can cover at most one distinct request position. Extra
    // separators or malformed rows can overestimate but never add a vote.
    fn ceiling(&self, summary: &str, matcher: Option<&AhoCorasick>) -> Evidence {
        // Every normalized token is a contiguous substring of the input
        // modulo ASCII case. A positive result still needs syntax checks.
        // When building the matcher fails, keep the structural bound alone.
        let mut distinct = self.words.len();
        if let Some(matcher) = matcher {
            let mut matches = matcher.find_overlapping_iter(summary);
            let Some(first) = matches.next() else {
                return Evidence::Absent;
            };
            // Distinct words are required for an ordered pair. A single
            // pattern can still support a guard or a failure.
            if !matches.any(|m| m.pattern() != first.pattern()) {
                distinct = 1;
            }
        }
        let guard = summary.contains(" guard ");
        let throw = summary.contains(" throw ");
        if !self.identifiers.is_empty() && (guard || throw) {
            return Evidence::NamedGuard;
        }
        let calls = summary.matches(" call ").count().min(distinct);
        if calls > 1 {
            Evidence::Calls(calls)
        } else if guard && throw && self.identifiers.is_empty() {
            Evidence::Failure(distinct)
        } else {
            Evidence::Absent
        }
    }

    fn strength(&self, summary: &str) -> Evidence {
        // Stack traversal reverses siblings. Use both coordinates and skip
        // old line-only records until the parser fingerprint refreshes them.
        let mut events = summary
            .lines()
            .filter_map(|event| {
                let (pos, event) = event.split_once(' ')?;
                let (pos, guard) = pos
                    .split_once('@')
                    .map_or((pos, None), |(pos, guard)| (pos, Some(guard)));
                let (line, column) = pos.split_once(':')?;
                let (kind, names) = event.split_once(' ')?;
                Some((
                    line.parse::<usize>().ok()?,
                    column.parse::<usize>().ok()?,
                    kind,
                    names,
                    pos,
                    guard,
                ))
            })
            .collect::<Vec<_>>();
        events.sort_by_key(|&(line, column, kind, ..)| (line, column, kind != "guard"));
        let mut guards = HashMap::new();
        let mut failure = 0;
        let mut order = Order::default();
        let mut missing = self.identifiers.clone();

        for (_, _, kind, names, at, owner) in events {
            // A list of variables in separate conditions is not a joint guard.
            if !self.identifiers.is_empty()
                && matches!(kind, "guard" | "throw")
                && self
                    .identifiers
                    .iter()
                    .all(|id| names.split_whitespace().any(|n| n.eq_ignore_ascii_case(id)))
            {
                // A named guard needs at least as much lexical support
                // as unexplained context. A variable alone cannot explain
                // a sequence of operations.
                let parts = terms(names);
                let covered = parts.split_whitespace().collect::<HashSet<_>>();
                let matched = self
                    .words
                    .keys()
                    .filter(|w| covered.contains(w.as_str()))
                    .count();
                if matched > 0 && matched >= self.words.len() - matched {
                    return Evidence::NamedGuard;
                }
            }
            match kind {
                "guard" => {
                    let parts = terms(names);
                    let matched = parts
                        .split_whitespace()
                        .filter(|w| self.words.contains_key(*w))
                        .collect::<HashSet<_>>();
                    guards.insert(at, matched.len());
                }
                "throw" => {
                    // Old summaries have no structural link. Never guess
                    // the owner of an exception from physical proximity.
                    if let Some(matched) = owner.and_then(|pos| guards.get(pos)) {
                        failure = failure.max(*matched);
                    }
                }
                "call" => {
                    for name in names.split_whitespace() {
                        missing.remove(&name.to_ascii_lowercase());
                    }
                    let Some(callee) = names.split_whitespace().last() else {
                        continue;
                    };
                    // Prefer an exact token. For compound names use the
                    // rightmost matching component (usually the operation).
                    let parts = terms(callee);
                    if let Some(&position) =
                        self.words.get(&callee.to_ascii_lowercase()).or_else(|| {
                            parts
                                .split_whitespace()
                                .rev()
                                .find_map(|w| self.words.get(w))
                        })
                    {
                        order.observe(position, missing.is_empty());
                    }
                }
                _ => {}
            }
        }
        if order.aligned(self) {
            Evidence::Calls(order.completed)
        } else if self.identifiers.is_empty() && failure > 0 {
            Evidence::Failure(failure)
        } else {
            Evidence::Absent
        }
    }
}

impl CodeIndex<'_> {
    pub(super) fn prefer_behavior(
        &self,
        query: &Query<'_>,
        ranked: &mut [(f32, i64)],
        verified: &mut Verified,
    ) -> Result<Option<i64>> {
        let Some(request) = Request::from_query(query) else {
            return Ok(None);
        };
        if query.quoted_call || request.words.is_empty() || ranked.len() < 2 {
            return Ok(None);
        }
        // Pre-refresh databases do not have the optional behavior table.
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_behavior')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        let source = &query.source;
        let language = query.language;
        let matcher = request.matcher();
        let ids = serde_json::to_string(&ranked.iter().map(|&(_, id)| id).collect::<Vec<_>>())?;
        // Stream only summaries. A sparse list of survivors restores input order
        // without asking SQLite to sort the full text of every summary.
        let mut stmt = self.db.prepare_cached(
            "SELECT j.key,b.summary FROM json_each(?1) j
             CROSS JOIN code_behavior b ON b.symbol=j.value
             CROSS JOIN code_symbol s ON s.id=b.symbol
             CROSS JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND s.is_test=0",
        )?;
        let mut rows = stmt.query(params![ids, self.project])?;
        let mut candidates = Vec::new();
        let question = query.question.is_some() || query.prose.trim_end().ends_with(['?', '？']);
        // A trailing named object can be the target of an imperative.
        // Keep the distribution check when the name is the subject of
        // a report or is mentioned without any other request.
        let line = query
            .prose
            .trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
        let object = line
            .rsplit_once(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .is_some_and(|(prefix, name)| {
                prefix.contains(char::is_alphanumeric)
                    && request.identifiers.contains(&name.to_ascii_lowercase())
            });
        while let Some(row) = rows.next()? {
            let summary = row.get_ref(1)?.as_str()?;
            let ceiling = request.ceiling(summary, matcher.as_ref());
            if ceiling > Evidence::Absent {
                let pos = row.get::<_, i64>(0)? as usize;
                // Borrow one SQLite row at a time. Keep only its ordinal and
                // structural evidence, even for a broad overlapping query.
                let strength = request.strength(summary);
                if strength != Evidence::Absent {
                    candidates.push((pos, strength));
                }
            }
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        candidates.sort_unstable_by_key(|c| c.0);
        let mut metadata = self.db.prepare_cached(
            "SELECT f.path,f.digest,s.is_test,s.file FROM code_symbol s
             JOIN code_file f ON s.file=f.id WHERE s.id=? AND f.project=?",
        )?;
        let mut best = Evidence::Absent;
        let mut winner = None;
        let mut first_test = None;
        let upper = std::cell::OnceCell::new();
        for (pos, strength) in candidates {
            if strength <= best {
                continue;
            }
            let (score, id) = ranked[pos];
            // A single variable in an issue report does not establish
            // that the author is looking for a guard.
            if !question
                && !object
                && strength == Evidence::NamedGuard
                && request.identifiers.len() == 1
                && !upper
                    .get_or_init(|| first::upper_class(ranked.iter().map(|v| v.0)))
                    .contains(Some(score))
            {
                continue;
            }
            // A generic guard needs both a verified leading test and
            // independent support from the full retrieval distribution.
            if strength == Evidence::Failure(1) {
                if first_test.is_none() {
                    let mut rows = metadata.query(params![ranked[0].1, self.project])?;
                    first_test = Some(if let Some(first) = rows.next()? {
                        let path = first.get_ref(0)?.as_str()?;
                        (first.get::<_, bool>(2)? || super::source::test_path(path))
                            && verify(verified, Path::new(self.project), path, first.get(1)?)?
                    } else {
                        false
                    });
                }
                if first_test != Some(true)
                    || !upper
                        .get_or_init(|| first::upper_class(ranked.iter().map(|v| v.0)))
                        .contains(Some(score))
                {
                    continue;
                }
            }
            let mut rows = metadata.query(params![id, self.project])?;
            let Some(row) = rows.next()? else { continue };
            let path = row.get_ref(0)?.as_str()?;
            let test = row.get::<_, bool>(2)? || super::source::test_path(path);
            if test
                || !source.preferred(path, false)
                || query.excludes(path)
                || language.is_some_and(|lang| Language::of(Path::new(path)) != Some(lang))
            {
                continue;
            }
            if !verify(verified, Path::new(self.project), path, row.get(1)?)? {
                continue;
            }
            best = strength;
            winner = Some((id, row.get::<_, i64>(3)?));
            // Only a named guard can outrank complete call coverage.
            if best == Evidence::NamedGuard
                || (request.identifiers.is_empty() && best == Evidence::Calls(request.words.len()))
            {
                break;
            }
        }
        let Some((id, file)) = winner else {
            return Ok(None);
        };
        // Calls and failures corroborate a file. Its first production
        // symbol can lack a behavior summary. Resolve it only on demand.
        let id = if best == Evidence::NamedGuard {
            id
        } else {
            self.db.query_row(
                "SELECT s.id FROM json_each(?1) j CROSS JOIN code_symbol s ON s.id=j.value
                 WHERE s.file=?2 AND s.is_test=0 ORDER BY j.key LIMIT 1",
                params![ids, file],
                |r| r.get(0),
            )?
        };
        if ranked[0].1 != id {
            first::promote(ranked, id);
            return Ok(Some(id));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest;
    use Evidence::*;

    #[test]
    fn ordered_pair_survives_context_and_punctuation() {
        for task in [
            "Trace decode and store",
            "Trace decode and store.",
            "Which module handles decode and store?",
            "追踪 decode、store 的顺序。",
            "查看 decode 和 store 的调用顺序",
            "Storage bug\nWhere do we decode and store",
        ] {
            let request = Request::parse(task).unwrap_or_else(|| panic!("{task}"));
            assert_eq!(
                request.strength("1:1 call decode\n2:1 call store"),
                Calls(2),
                "{task}"
            );
            assert_eq!(
                request.strength("1:1 call store\n2:1 call decode"),
                Absent,
                "{task}"
            );
        }
    }

    #[test]
    fn partial_lists_need_more_than_a_fixed_number_of_calls() {
        let task = "Trace parse, pack, write, read, fetch, decode, store";
        let request = Request::parse(task).unwrap();
        assert_eq!(
            request.strength("1:1 call parse\n2:1 call pack\n3:1 call write"),
            Absent
        );
        assert_eq!(request.strength("1:1 call parse\n2:1 call pack\n3:1 call write\n4:1 call read\n5:1 call fetch\n6:1 call decode"), Calls(6));
    }

    #[test]
    fn hidden_or_excluded_language_cannot_supply_actions_or_receivers() {
        for task in [
            "Do not read, search for decode and store",
            "不要 read，追踪 decode、store",
            "Trace decode and store [link](old_receiver)",
            "Trace decode and store without oldReceiver",
            "Trace decode and store `cache.old_receiver`",
        ] {
            let request = Request::parse(task).unwrap();
            assert!(request.identifiers.is_empty(), "{task}");
            assert_eq!(
                request.strength("1:1 call read\n2:1 call decode\n3:1 call store"),
                Calls(2),
                "{task}"
            );
        }
        for id in ["request_id", "`request_id`", "`requestId`"] {
            let request = Request::parse(&format!("Where is {id} validated?")).unwrap();
            assert_eq!(
                request.strength("1:1 guard request_id requestId"),
                NamedGuard,
                "{id}"
            );
        }
    }

    #[test]
    fn same_line_calls_follow_source_order_in_both_walkers() {
        let request = Request::parse("Where does the client read, decode and store it?").unwrap();
        for (path, signature) in [
            ("task.rs", "fn run()"),
            ("task.ts", "function run()"),
            ("task.go", "package main\nfunc run()"),
            ("task.kt", "fun run()"),
        ] {
            for (calls, expected) in [
                ("read(); decode(); store();", Calls(3)),
                ("decode(); read(); decode(); store();", Calls(3)),
                ("store(); decode(); read();", Absent),
                ("read().decode().store();", Calls(3)),
                ("store().decode().read();", Absent),
            ] {
                let src = format!("{signature} {{ {calls} }}");
                let (symbols, _, _) = crate::parse::extract_path(Path::new(path), &src).unwrap();
                let summary = &symbols.iter().find(|s| s.name == "run").unwrap().behavior;
                assert_eq!(
                    request.strength(summary),
                    expected,
                    "{path}: {calls} {summary}"
                );
            }
        }
    }

    #[test]
    fn an_exception_must_belong_to_the_condition() {
        let query = Request::parse("Where is the tenant revision checked?").unwrap();
        for (body, expected) in [
            (
                "if (tenant.revision) {\n a();\n b();\n c();\n d();\n throw Error(); }",
                Failure(2),
            ),
            ("if (tenant.revision) log(); throw Error();", Absent),
            ("if (tenant.revision) log(); else throw Error();", Absent),
            (
                "if (tenant.revision) later(() => { throw Error(); });",
                Absent,
            ),
            (
                "if (tenant.revision) { if (other) log(); throw Error(); }",
                Failure(2),
            ),
            ("if (tenant.revision) { if (other) throw Error(); }", Absent),
        ] {
            let src = format!("function run() {{ {body} }}");
            let (symbols, _, _) = crate::parse::extract_path(Path::new("a.ts"), &src).unwrap();
            let summary = &symbols.iter().find(|s| s.name == "run").unwrap().behavior;
            assert_eq!(query.strength(summary), expected, "{src}: {summary}");
        }
        assert_eq!(
            query.strength("1:1 guard tenant revision\n1:7 throw Error"),
            Absent
        );
    }

    #[test]
    fn require_multiple_clues_and_ordered_evidence() {
        assert!(
            Request::parse("Merge adjacent strings.\nThe implementation checks each index.")
                .is_none()
        );
        assert!(Request::parse("`Which function handles it?`").is_none());
        assert!(Request::parse("> 在哪里写入？").is_none());
        let followup = Request::parse("A storage bug\nWhere is the tenantId validated?").unwrap();
        assert_eq!(followup.strength("1:1 guard tenantId"), NamedGuard);
        for prompt in [
            "Trace read, decode and store",
            "追踪 read、decode、store 的执行顺序",
        ] {
            assert_eq!(
                Request::parse(prompt)
                    .unwrap()
                    .strength("1:1 call read\n1:2 call decode\n1:3 call store"),
                Calls(3)
            );
        }
        let issue =
            Request::parse("Fix the bug where accountId validation rejects valid input.").unwrap();
        assert_eq!(issue.strength("1:1 guard accountId"), Absent);
        assert!(Request::parse("In the client, where is accountId validated?").is_some());
        assert!(Request::parse("Where is accountId validated").is_some());
        assert!(Request::parse("¿Se valida accountId?").is_some());
        let quote = Request::parse("Die Methode `where?` ist defekt").unwrap();
        assert!(!quote.words.contains_key("where"));
        assert_eq!(
            Request::parse("Fix `read decode save`")
                .unwrap()
                .strength("1:1 call read\n1:3 call decode\n1:5 call save"),
            Absent
        );
        let with_sample =
            Request::parse("Where is accountId validated?\n\n```\nunrelated_id\n```").unwrap();
        assert_eq!(with_sample.strength("1:1 guard accountId"), NamedGuard);
        let check =
            Request::parse("Where is the tenant revision check that throws an exception?").unwrap();
        assert_eq!(
            check.strength("12:1@11:1 throw Conflict\n11:1 guard tenant revision\n"),
            Failure(2)
        );
        assert_eq!(
            check.strength("10:1 throw Conflict\n11:1 guard tenant revision\n"),
            Absent
        );
        assert_eq!(
            check.strength("11:1 guard tenant revision\n40:1 throw Conflict\n"),
            Absent
        );
        let multiple = Request::parse("Where are userId and tenantId validated?").unwrap();
        assert_eq!(
            multiple.strength("1:1 guard userId\n2:1 guard tenantId\n3:1 throw Invalid\n"),
            Absent
        );
        assert_eq!(
            multiple.strength("1:1 guard userId\n2:1 throw Invalid\n"),
            Absent
        );
        assert_eq!(
            multiple.strength("1:1 guard userId tenantId\n2:1 throw Invalid\n"),
            NamedGuard
        );
        let write =
            Request::parse("Where does the client read a stream, decode and store it?").unwrap();
        assert_eq!(
            write.strength("5:1 call store\n2:1 call stream read\n3:1 call decode\n"),
            Calls(3)
        );
        assert_eq!(
            write.strength("1:1 call store\n2:1 call stream read\n3:1 call decode\n"),
            Absent
        );
        assert_eq!(
            write.strength("1:1 call decode\n2:1 call decode\n3:1 call store\n"),
            Absent
        );
    }

    #[test]
    fn matching_a_variable_alone_does_not_outrank_ordered_calls() {
        let request = Request::parse("Where do we read, decode and store accountId?").unwrap();
        assert_eq!(request.strength("1:1 guard accountId"), Absent);
        assert_eq!(
            request.strength("1:1 call accountId read\n2:1 call decode\n3:1 call store"),
            Calls(3)
        );
        assert_eq!(
            request.strength(
                "1:1 call read\n2:1 call decode\n3:1 call store\n4:1 call accountId store"
            ),
            Calls(3)
        );
    }

    #[test]
    fn ordered_calls_require_the_named_receiver_before_completion() {
        for query in [
            "Where does inputStream read, decode, validate and save?",
            "在哪里对 inputStream 调用 read、decode、save？",
        ] {
            let request = Request::parse(query).unwrap();
            assert_eq!(
                request.strength("1:1 call inputStream read\n2:1 call decode\n3:1 call save"),
                Calls(3)
            );
            assert_eq!(
                request.strength(
                    "1:1 call read\n2:1 call decode\n3:1 call save\n4:1 call inputStream"
                ),
                Absent
            );
            assert_eq!(
                request.strength("1:1 call inputStream read\n2:1 call save\n3:1 call decode"),
                Absent
            );
        }
    }

    #[test]
    fn sequence_coverage_includes_late_contradictions_and_retries() {
        let query = Request::parse("Where are fold and stamp?").unwrap();
        assert_eq!(query.strength("1:1 call fold\n1:4 call stamp"), Calls(2));
        let query = Request::parse("Where are fold, stamp, orbit and write?").unwrap();
        let all = "1:1 call fold\n1:4 call stamp\n1:7 call orbit\n1:9 call write";
        assert_eq!(query.strength(all), Calls(4));
        let wrong = "1:1 call fold\n1:4 call stamp\n1:7 call write\n1:9 call orbit";
        assert_eq!(query.strength(wrong), Absent);
        assert_eq!(
            query.strength(&format!("{wrong}\n2:1 call write")),
            Calls(4)
        );
    }

    #[test]
    fn arbitrary_calls_are_ordered_without_implicit_synonyms() {
        for (task, a, b, c) in [
            (
                "Where do we read, decode and store?",
                "read",
                "decode",
                "store",
            ),
            (
                "Where do we fold, stamp and orbit?",
                "fold",
                "stamp",
                "orbit",
            ),
        ] {
            let request = Request::parse(task).unwrap();
            let sequence =
                |x, y, z| request.strength(&format!("1:1 call {x}\n2:1 call {y}\n3:1 call {z}"));
            assert_eq!(sequence(a, b, c), Calls(3));
            assert_eq!(sequence(b, a, c), Absent);
            assert_eq!(sequence(a, b, "persist"), Absent);
        }
        let repeated = Request::parse("Where do we fold stamp orbit?").unwrap();
        assert_eq!(
            repeated.strength(
                "1:1 call foldStampOrbit\n2:1 call foldStampOrbit\n3:1 call foldStampOrbit"
            ),
            Absent
        );
        let query = Request::parse("在哪里检查摘要和清单？").unwrap();
        assert_eq!(
            query.strength("1:1 guard digest manifest\n2:1 throw Error"),
            Absent
        );
    }

    #[test]
    fn pruning_never_underestimates_behavior_evidence() {
        let events = [
            "1:1 guard tenantId revision",
            "1:8@1:1 throw Error",
            "2:1 call tenantId fold",
            "3:1 call stamp",
            "4:1 call fold",
            "5:1 call stamp",
            "6 call stamp",
            "7:1 throw tenantId",
        ];
        for task in [
            "Where is tenantId validated?",
            "Where is tenant revision checked?",
            "Trace fold and stamp",
            "Trace tenantId fold and stamp",
            "追踪 stamp、fold",
        ] {
            let request = Request::parse(task).unwrap();
            let matcher = request.matcher().unwrap();
            for mask in 0..1 << events.len() {
                let summary = events
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &event)| (mask & (1 << i) != 0).then_some(event))
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    request.strength(&summary) <= request.ceiling(&summary, Some(&matcher)),
                    "{task} {summary}"
                );
            }
        }
    }

    #[test]
    fn overlapping_patterns_keep_compound_and_non_ascii_evidence() {
        for (task, summary) in [
            (
                "Trace fold and folder",
                "1:1 call FOLD\n2:1 call makeFolder",
            ),
            ("Trace map and remap", "1:1 call map\n2:1 call REMAP"),
            ("Trace café and fold", "1:1 call café\n2:1 call fold"),
        ] {
            let request = Request::parse(task).unwrap();
            let matcher = request.matcher().unwrap();
            assert_eq!(request.strength(summary), Calls(2), "{task}");
            assert!(request.ceiling(summary, Some(&matcher)) >= Calls(2));
            assert!(request.ceiling(summary, None) >= Calls(2));
        }
    }

    #[test]
    fn late_evidence_survives_unrelated_candidates_and_preserves_ties() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let paths = ["other.rs", "first.rs", "second.rs", "test/mock.rs"];
        for (i, path) in paths.iter().enumerate() {
            std::fs::create_dir_all(root.join(path).parent().unwrap())?;
            std::fs::write(root.join(path), path)?;
            db.execute(
                "INSERT INTO code_file(id,project,path,digest) VALUES(?,?,?,?)",
                params![i as i64 + 1, project, path, digest(path)],
            )?;
        }
        // Use distinct ids and reverse the two matching ids in retrieval
        // order. Equal evidence must not be broken by database row order.
        db.execute_batch(
            "
            WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<128)
            INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
              SELECT i,1,'other','other','function',i,i,'','[]' FROM ids;
            UPDATE code_symbol SET file=4 WHERE id=1;
            UPDATE code_symbol SET file=2 WHERE id IN (126,128);
            UPDATE code_symbol SET file=3 WHERE id=127;
            INSERT INTO code_behavior SELECT id,'1:1 guard tenantId' FROM code_symbol
              WHERE id IN (1,127,128);
        ",
        )?;
        let index = CodeIndex::new(&db, project);
        db.execute("UPDATE code_symbol SET name='cachePolicy' WHERE id=2", [])?;
        for q in [
            "otherName ".repeat(12) + "cachePolicy",
            "cachePolicy ".to_owned() + &"otherName ".repeat(12),
        ] {
            let mut scores = super::super::Scores::new();
            index.identifiers(&q, &mut scores)?;
            assert_eq!(scores[&2].identifier.as_deref(), Some("cachepolicy"));
        }
        let run = |task: &str| {
            let mut ranked = (1..=128).map(|i| (1. / i as f32, i)).collect::<Vec<_>>();
            ranked.swap(126, 127);
            let mut verified = Verified::new(paths.iter().map(|p| p.to_string()).collect());
            index.prefer_behavior(&Query::parse(task), &mut ranked, &mut verified)
        };
        assert_eq!(run("Check tenantId")?, Some(128));
        assert_eq!(run("校验 tenantId")?, Some(128));
        assert_eq!(run("tenantId")?, None);
        assert_eq!(run("tenantId crash")?, None);
        assert_eq!(run("tenantId crashes during startup")?, None);
        assert_eq!(run("启动时 tenantId 导致崩溃")?, None);
        assert_eq!(run("Where is tenantId checked?")?, Some(128));
        db.execute(
            "UPDATE code_behavior SET summary=?",
            ["1:1 call fold\n2:1 call stamp"],
        )?;
        // A sequence corroborates its file, including a lead without a summary.
        assert_eq!(run("Trace fold and stamp")?, Some(126));
        std::fs::write(root.join("first.rs"), "stale")?;
        assert_eq!(run("Trace fold and stamp")?, Some(127));
        assert_eq!(run("Trace stamp and fold")?, None);
        Ok(())
    }

    #[test]
    fn promote_only_visible_current_production_evidence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let files = [
            ("definition.ts", ""),
            ("test/input.ts", "2:1 guard accountId"),
            ("logic.ts", "2:1 guard accountId"),
        ];
        for (i, (path, summary)) in files.iter().enumerate() {
            std::fs::create_dir_all(root.join(path).parent().unwrap())?;
            std::fs::write(root.join(path), path)?;
            db.execute(
                "INSERT INTO code_file(id,project,path,digest) VALUES(?,?,?,?)",
                params![i as i64 + 1, project, path, digest(path)],
            )?;
            db.execute("INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
                VALUES(?1,?1,'check','check','function',1,2,'','[]')",params![i as i64 + 1])?;
            db.execute(
                "INSERT INTO code_behavior VALUES(?,?)",
                params![i as i64 + 1, summary],
            )?;
        }
        let index = CodeIndex::new(&db, project);
        let run = |count: usize, task: &str| {
            let mut ranked = [(1., 1), (0.9, 2), (0.8, 3)];
            let mut verified = Verified::new(
                files
                    .iter()
                    .take(count)
                    .map(|(p, _)| p.to_string())
                    .collect(),
            );
            index.prefer_behavior(&Query::parse(task), &mut ranked, &mut verified)
        };
        let query = "Where is accountId validated?";
        assert_eq!(run(3, "Which function validates accountId?")?, Some(3));
        assert_eq!(run(3, query)?, Some(3));
        db.execute("INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
                    VALUES(4,1,'validate','validate','function',2,2,'','[]')", [])?;
        db.execute(
            "INSERT INTO code_behavior VALUES(4,'2:1 guard accountId')",
            [],
        )?;
        let mut same_file = [(1., 1), (0.8, 4)];
        let mut visible = Verified::new(["definition.ts".to_owned()].into_iter().collect());
        assert_eq!(
            index.prefer_behavior(&Query::parse(query), &mut same_file, &mut visible)?,
            Some(4)
        );
        assert_eq!(same_file[0].1, 4);
        assert_eq!(run(2, query)?, None);
        assert_eq!(run(3, "Where is `validate(accountId)` called?")?, None);
        db.execute(
            "UPDATE code_behavior SET summary=? WHERE symbol=1",
            ["1:1 guard client data\n2:1@1:1 throw Error"],
        )?;
        db.execute(
            "UPDATE code_behavior SET summary=? WHERE symbol=3",
            ["1:1 call read\n2:1 call decode\n3:1 call save"],
        )?;
        assert_eq!(
            run(3, "Where does the client read, decode and save data?")?,
            Some(3)
        );
        db.execute(
            "UPDATE code_behavior SET summary='2:1 guard accountId' WHERE symbol=3",
            [],
        )?;
        std::fs::write(root.join("logic.ts"), "changed")?;
        assert_eq!(run(3, query)?, None);
        Ok(())
    }
}
