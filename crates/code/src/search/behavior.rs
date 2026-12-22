//! Rerank existing candidates only. A guard, exception or sequence of calls
//! provides evidence for an implementation, not proof of runtime control flow.
use super::{
    CodeIndex, Verified, first, language::Language, source::SourcePreference, terms, verify,
};
use anyhow::Result;
use rusqlite::params;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

struct Request {
    words: HashMap<String, usize>,
    identifiers: HashSet<String>,
}

impl Request {
    fn parse(task: &str) -> Option<Self> {
        let lower = task.to_ascii_lowercase();
        // A bug report or procedure may mention many checks incidentally.
        // Only let this signal override the rank for a direct location question.
        let lead = lower.lines().map(str::trim).find(|line| !line.is_empty())?;
        let location_phrases = [
            "which function",
            "which method",
            "which file",
            "locate ",
            "find the ",
            "在哪",
            "哪里",
            "何处",
            "定位",
            "哪个",
            "哪段",
            "什么地方",
            "什么位置",
            "代码位置",
        ];
        let asks_for_location = location_phrases.iter().any(|word| lead.contains(word))
            || lead
                .split([',', '?', ':', '.', '!'])
                .any(|clause| clause.trim_start().starts_with("where "))
            || ["tell me where ", "show me where ", "find where "]
                .iter()
                .any(|prefix| lead.starts_with(prefix));
        if !asks_for_location {
            return None;
        }
        // Match only terms supplied by the caller. The bilingual search
        // branch owns translation, so this pass never injects synonyms.
        let body = location_phrases
            .iter()
            .find_map(|prefix| {
                lower
                    .trim_start()
                    .starts_with(prefix)
                    .then(|| &task.trim_start()[prefix.len()..])
            })
            .unwrap_or(task);
        let normalized = terms(body);
        let mut words = HashMap::new();
        for (i, word) in super::query_terms(&normalized).enumerate() {
            words.entry(word.to_owned()).or_insert(i);
        }
        let identifiers = task
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| {
                s.len() >= 3
                    && ((s.bytes().any(|b| b.is_ascii_digit())
                        && s.bytes().any(|b| b.is_ascii_uppercase()))
                        || s.contains('_')
                        || s.as_bytes()
                            .windows(2)
                            .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase()))
            })
            .map(str::to_ascii_lowercase)
            .collect();
        Some(Self { words, identifiers })
    }

    fn strength(&self, summary: &str) -> usize {
        // Stack traversal reverses siblings. Use both coordinates and skip
        // old line-only records until the parser fingerprint refreshes them.
        let mut events = summary
            .lines()
            .filter_map(|event| {
                let (pos, event) = event.split_once(' ')?;
                let (line, column) = pos.split_once(':')?;
                let (kind, names) = event.split_once(' ')?;
                Some((
                    line.parse::<usize>().ok()?,
                    column.parse::<usize>().ok()?,
                    kind,
                    names,
                ))
            })
            .collect::<Vec<_>>();
        events.sort_by_key(|&(line, column, kind, _)| (line, column, kind != "guard"));
        let mut guard = None;
        let mut failure = 0;
        // Keep the earliest query position per distinct prefix. A later
        // occurrence of the same callee can still extend a different prefix.
        let mut singles = HashMap::<&str, usize>::new();
        let mut pairs = HashMap::<(&str, &str), usize>::new();
        let mut missing = self.identifiers.clone();

        for (line, _, kind, names) in events {
            // A list of variables in separate conditions is not a joint guard.
            if !self.identifiers.is_empty()
                && matches!(kind, "guard" | "throw")
                && self
                    .identifiers
                    .iter()
                    .all(|id| names.split_whitespace().any(|n| n.eq_ignore_ascii_case(id)))
            {
                // Allow one unspoken operation (the condition or failure
                // itself). An identifier alone cannot explain a sequence.
                let parts = terms(names);
                let covered = parts.split_whitespace().collect::<HashSet<_>>();
                if self
                    .words
                    .keys()
                    .filter(|w| !covered.contains(w.as_str()))
                    .nth(1)
                    .is_none()
                {
                    return 6;
                }
            }
            match kind {
                "guard" => {
                    let parts = terms(names);
                    let matched = parts
                        .split_whitespace()
                        .filter(|w| self.words.contains_key(*w))
                        .collect::<HashSet<_>>();
                    guard = Some((line, matched.len()));
                }
                "throw" => {
                    if let Some((start, matched)) = guard
                        && line - start <= 3
                    {
                        failure = failure.max(matched);
                    }
                }
                "call" => {
                    for name in names.split_whitespace() {
                        missing.remove(&name.to_ascii_lowercase());
                    }
                    let Some(callee) = names.split_whitespace().last() else {
                        continue;
                    };
                    let parts = terms(callee);
                    for position in parts
                        .split_whitespace()
                        .filter_map(|w| self.words.get(w).copied())
                    {
                        if missing.is_empty()
                            && pairs
                                .iter()
                                .any(|(&(a, b), &end)| a != callee && b != callee && end < position)
                        {
                            return 3;
                        }
                        for (&first, &start) in &singles {
                            if first != callee && start < position {
                                let end = pairs.entry((first, callee)).or_insert(position);
                                *end = (*end).min(position);
                            }
                        }
                        let start = singles.entry(callee).or_insert(position);
                        *start = (*start).min(position);
                    }
                }
                _ => {}
            }
        }
        // Never combine identifiers from separate conditions.
        if !self.identifiers.is_empty() {
            return 0;
        }
        match failure {
            0 => 0,
            1 => 2,
            _ => 4,
        }
    }
}

impl CodeIndex<'_> {
    pub(super) fn prefer_behavior(
        &self,
        task: &str,
        ranked: &mut [(f32, i64)],
        verified: &mut Verified,
    ) -> Result<Option<i64>> {
        let Some(request) = Request::parse(task) else {
            return Ok(None);
        };
        if first::quoted_call(task) || super::recall::describes_test(task) {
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
        let source = SourcePreference::new(task);
        let language = Language::request(task);
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,f.digest,coalesce(b.summary,''),s.is_test FROM code_symbol s
             LEFT JOIN code_behavior b ON b.symbol=s.id
             JOIN code_file f ON s.file=f.id WHERE s.id=? AND f.project=?",
        )?;
        let mut best = (false, false, 0);
        let mut winner = None;
        let mut first_test = false;
        let mut file_leads = HashMap::new();
        let mut cache = HashMap::new();
        for (pos, &(_, id)) in ranked.iter().take(48).enumerate() {
            let mut rows = stmt.query(params![id, self.project])?;
            let Some(row) = rows.next()? else { continue };
            let path = row.get_ref(0)?.as_str()?;
            let test = row.get::<_, bool>(3)?
                || path
                    .split(['/', '.', '_', '-'])
                    .any(|p| matches!(p, "tests" | "test" | "spec"));
            if pos == 0 && test {
                first_test = verify(verified, Path::new(self.project), path, row.get(1)?)?;
            }
            if test
                || source.weight(path) < 1.
                || language.is_some_and(|lang| Language::of(Path::new(path)) != Some(lang))
            {
                continue;
            }
            let lead = *file_leads.entry(path.to_owned()).or_insert(id);
            // Score duplicate summaries only once, preserving the original
            // file paths and verifying each proposed winner independently.
            let summary = row.get_ref(2)?.as_str()?;
            if summary.is_empty() {
                continue;
            }
            let strength = if let Some(&value) = cache.get(summary) {
                value
            } else {
                let value = request.strength(summary);
                cache.insert(summary.to_owned(), value);
                value
            };
            // Prefer an ordered sequence over a generic guard and failure.
            let priority = (strength == 6, strength == 3, strength);
            if priority <= best
                || (strength == 2 && (!first_test || pos > 3))
                || (strength == 3 && pos > 24)
            {
                continue;
            }
            if !verify(verified, Path::new(self.project), path, row.get(1)?)? {
                continue;
            }
            best = priority;
            // Weak behavior matches corroborate a file. Preserve its
            // existing best symbol unless the request names a specific guard.
            winner = Some(if strength == 6 { id } else { lead });
        }
        if let Some(id) = winner
            && ranked[0].1 != id
        {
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
                ("read(); decode(); store();", 3),
                ("decode(); read(); decode(); store();", 3),
                ("store(); decode(); read();", 0),
                ("read().decode().store();", 3),
                ("store().decode().read();", 0),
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
    fn require_multiple_clues_and_ordered_evidence() {
        assert!(
            Request::parse("Merge adjacent strings.\nThe implementation checks each index.")
                .is_none()
        );
        assert!(Request::parse("A storage bug\nWhere is the tenantId validated?").is_none());
        assert!(
            Request::parse("Fix the bug where accountId validation rejects valid input.").is_none()
        );
        assert!(Request::parse("In the client, where is accountId validated?").is_some());
        let check =
            Request::parse("Where is the tenant revision check that throws an exception?").unwrap();
        assert_eq!(
            check.strength("12:1 throw Conflict\n11:1 guard tenant revision\n"),
            4
        );
        assert_eq!(
            check.strength("10:1 throw Conflict\n11:1 guard tenant revision\n"),
            0
        );
        assert_eq!(
            check.strength("11:1 guard tenant revision\n40:1 throw Conflict\n"),
            0
        );
        let multiple = Request::parse("Where are userId and tenantId validated?").unwrap();
        assert_eq!(
            multiple.strength("1:1 guard userId\n2:1 guard tenantId\n3:1 throw Invalid\n"),
            0
        );
        assert_eq!(
            multiple.strength("1:1 guard userId\n2:1 throw Invalid\n"),
            0
        );
        assert_eq!(
            multiple.strength("1:1 guard userId tenantId\n2:1 throw Invalid\n"),
            6
        );
        let write =
            Request::parse("Where does the client read a stream, decode and store it?").unwrap();
        assert_eq!(
            write.strength("5:1 call store\n2:1 call stream read\n3:1 call decode\n"),
            3
        );
        assert_eq!(
            write.strength("1:1 call store\n2:1 call stream read\n3:1 call decode\n"),
            0
        );
        assert_eq!(
            write.strength("1:1 call decode\n2:1 call decode\n3:1 call store\n"),
            0
        );
    }

    #[test]
    fn matching_a_variable_alone_does_not_outrank_ordered_calls() {
        let request = Request::parse("Where do we read, decode and store accountId?").unwrap();
        assert_eq!(request.strength("1:1 guard accountId"), 0);
        assert_eq!(
            request.strength("1:1 call accountId read\n2:1 call decode\n3:1 call store"),
            3
        );
        assert_eq!(
            request.strength(
                "1:1 call read\n2:1 call decode\n3:1 call store\n4:1 call accountId store"
            ),
            3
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
                3
            );
            assert_eq!(
                request.strength(
                    "1:1 call read\n2:1 call decode\n3:1 call save\n4:1 call inputStream"
                ),
                0
            );
            assert_eq!(
                request.strength("1:1 call inputStream read\n2:1 call save\n3:1 call decode"),
                0
            );
        }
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
            assert_eq!(sequence(a, b, c), 3);
            assert_eq!(sequence(b, a, c), 0);
            assert_eq!(sequence(a, b, "persist"), 0);
        }
        let repeated = Request::parse("Where do we fold stamp orbit?").unwrap();
        assert_eq!(
            repeated.strength(
                "1:1 call foldStampOrbit\n2:1 call foldStampOrbit\n3:1 call foldStampOrbit"
            ),
            0
        );
        let query = Request::parse("在哪里检查摘要和清单？").unwrap();
        assert_eq!(
            query.strength("1:1 guard digest manifest\n2:1 throw Error"),
            0
        );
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
            index.prefer_behavior(task, &mut ranked, &mut verified)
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
            index.prefer_behavior(query, &mut same_file, &mut visible)?,
            Some(4)
        );
        assert_eq!(same_file[0].1, 4);
        assert_eq!(run(2, query)?, None);
        assert_eq!(run(3, "Where is `validate(accountId)` called?")?, None);
        db.execute(
            "UPDATE code_behavior SET summary=? WHERE symbol=1",
            ["1:1 guard client data\n2:1 throw Error"],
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
