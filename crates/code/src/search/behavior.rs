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
    words: HashSet<String>,
    identifiers: HashSet<String>,
    validation: bool,
    write: bool,
}

impl Request {
    fn parse(task: &str) -> Option<Self> {
        let lower = task.to_ascii_lowercase();
        let mentions = |options: &[&str]| options.iter().any(|s| lower.contains(s));
        // A bug report or procedure may mention many checks incidentally.
        // Only let this signal override the rank for a direct location question.
        let lead = lower.lines().map(str::trim).find(|line| !line.is_empty())?;
        let asks_for_location = [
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
        ]
        .iter()
        .any(|word| lead.contains(word))
            || lead
                .split([',', '?', ':', '.', '!'])
                .any(|clause| clause.trim_start().starts_with("where "))
            || ["tell me where ", "show me where ", "find where "]
                .iter()
                .any(|prefix| lead.starts_with(prefix));
        if !asks_for_location {
            return None;
        }
        let validation = mentions(&[
            "validat", "reject", "throw", "raises", "raised", "check", "校验", "验证", "条件",
            "检查", "抛出", "异常", "拒绝",
        ]);
        let write = mentions(&["writ", "sav", "persist", "写入", "保存", "持久化"]);
        if !(validation || write) {
            return None;
        }
        let mut words: HashSet<_> = terms(task)
            .split_whitespace()
            .filter(|w| {
                w.len() >= 4
                    && !matches!(
                        *w,
                        "this"
                            | "that"
                            | "when"
                            | "which"
                            | "from"
                            | "where"
                            | "with"
                            | "return"
                            | "error"
                            | "value"
                            | "self"
                            | "data"
                            | "name"
                            | "file"
                            | "code"
                            | "text"
                            | "none"
                            | "true"
                            | "false"
                            | "function"
                            | "method"
                            | "check"
                    )
            })
            .map(String::from)
            .collect();
        // Normalize common operation words across English and Chinese. The
        // behavior index stores parser vocabulary, so one query term may map
        // to several structural events. This is deliberately bounded and
        // only affects the opt-in behavior reranker.
        for (triggers, aliases) in [
            (&["digest", "摘要"][..], &["digest", "summary", "hash"][..]),
            (&["manifest", "清单"][..], &["manifest", "list"][..]),
            (&["source", "源文件"][..], &["source", "read"][..]),
            (&["version", "版本"][..], &["version", "revision"][..]),
            (&["revision", "修订"][..], &["revision", "version"][..]),
            (
                &["archive", "归档"][..],
                &["archive", "backup", "store"][..],
            ),
            (&["backup", "备份"][..], &["backup", "archive", "store"][..]),
            (&["hash", "哈希"][..], &["hash", "digest"][..]),
            (&["request", "请求"][..], &["request", "response"][..]),
            (&["response", "响应"][..], &["response", "return"][..]),
            (&["read", "读取"][..], &["read", "load", "get"][..]),
            (&["decode", "解码"][..], &["decode", "parse"][..]),
            (
                &["validate", "validation", "校验", "验证", "检查"][..],
                &["validate", "guard", "check", "reject"][..],
            ),
            (
                &["throw", "raises", "异常", "抛出"][..],
                &["throw", "error", "fail"][..],
            ),
            (
                &["write", "写入"][..],
                &["write", "save", "store", "persist"][..],
            ),
            (
                &["persist", "持久化", "保存"][..],
                &["persist", "save", "store", "write"][..],
            ),
            (&["send", "发送"][..], &["send", "dispatch", "emit"][..]),
            (&["cancel", "取消"][..], &["cancel", "abort", "stop"][..]),
            (&["wake", "唤醒"][..], &["wake", "notify", "schedule"][..]),
        ] {
            if triggers.iter().any(|trigger| lower.contains(trigger)) {
                words.extend(aliases.iter().map(|alias| (*alias).to_owned()));
            }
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
        Some(Self {
            words,
            identifiers,
            validation,
            write,
        })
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
        let mut calls = HashSet::new();
        let mut matched_calls = 0;
        let mut written = false;
        let mut identifier_evidence = 0;
        let mut max_identifier_match = 0;

        for (line, _, kind, names) in events {
            let name_words = names.split_whitespace().collect::<HashSet<_>>();
            let matched_ids = self
                .identifiers
                .iter()
                .filter(|id| name_words.iter().any(|name| name.eq_ignore_ascii_case(id)))
                .count();
            identifier_evidence += matched_ids;
            max_identifier_match = max_identifier_match.max(matched_ids);
            // A list of variables in separate conditions is not a joint guard.
            if self.validation
                && !self.identifiers.is_empty()
                && matches!(kind, "guard" | "throw")
                && matched_ids == self.identifiers.len()
            {
                return 6;
            }
            let parts = terms(names);
            let matches = parts.split_whitespace().filter(|w| self.words.contains(*w));
            match kind {
                "guard" => guard = Some((line, matches.collect::<HashSet<_>>().len())),
                "throw" => {
                    if let Some((start, matched)) = guard
                        && line - start <= 3
                    {
                        failure = failure.max(matched);
                    }
                }
                "call" => {
                    // Require two distinct matching calls before the write.
                    if matched_calls >= 2
                        && names.split_whitespace().last().is_some_and(|name| {
                            terms(name).split_whitespace().any(|word| {
                                matches!(
                                    word,
                                    "write" | "save" | "persist" | "store" | "insert" | "writeall"
                                )
                            })
                        })
                    {
                        written = true;
                    }
                    let before = calls.len();
                    calls.extend(matches.map(String::from));
                    matched_calls += usize::from(calls.len() > before);
                }
                _ => {}
            }
        }
        // Keep identifier-bearing behavior evidence when one identifier is
        // traced through a guard and its failure or effect. Multiple
        // identifiers still need a joint guard to avoid mixing unrelated
        // conditions.
        if self.validation
            && !self.identifiers.is_empty()
            && (identifier_evidence == 0
                || (self.identifiers.len() > 1 && max_identifier_match < self.identifiers.len()))
        {
            return 0;
        }
        if self.validation && failure >= 2 {
            return 4;
        }
        if self.write && written {
            return 3;
        }
        if self.validation && failure > 0 {
            return 2;
        }
        0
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
        let mut best = 0;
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
            if strength <= best
                || (strength == 2 && (!first_test || pos > 3))
                || (strength == 3 && pos > 24)
            {
                continue;
            }
            if !verify(verified, Path::new(self.project), path, row.get(1)?)? {
                continue;
            }
            best = strength;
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
        let request = Request::parse("Where does the client read, decode and persist it?").unwrap();
        for (path, signature) in [
            ("task.rs", "fn run()"),
            ("task.ts", "function run()"),
            ("task.go", "package main\nfunc run()"),
            ("task.kt", "fun run()"),
        ] {
            for (calls, expected) in [
                ("read(); decode(); store();", 3),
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
        let single = Request::parse("Where is accountId validated and rejected?").unwrap();
        assert_eq!(
            single.strength("4:1 guard accountId\n5:1 throw InvalidAccount\n"),
            6
        );
        let chinese = Request::parse("在哪里校验 accountId 并抛出异常？").unwrap();
        assert_eq!(
            chinese.strength("4:1 guard accountId\n5:1 throw InvalidAccount\n"),
            6
        );
        let write =
            Request::parse("Where does the client read a stream, decode and persist it?").unwrap();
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
        std::fs::write(root.join("logic.ts"), "changed")?;
        assert_eq!(run(3, query)?, None);
        Ok(())
    }
}
