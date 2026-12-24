//! Pair a named Python test with calls from its indexed body. Unresolved
//! receiver matches are ranking hints only, never stored as resolved edges.
use super::{candidates::Seed, *};

fn affinity(owner: &str, receiver: &str, qualified: &str) -> usize {
    let Some((class, _)) = qualified.rsplit_once("::") else {
        return 0;
    };
    let hint = owner.strip_prefix("Test").unwrap_or(owner);
    let receiver = receiver.rsplit('.').next().unwrap_or_default();
    if class == receiver || class == hint {
        3
    } else if class.len() >= 4 && hint.starts_with(class) {
        2
    } else if class.len() >= 4 && hint.ends_with(class) && receiver.eq_ignore_ascii_case(class) {
        1
    } else {
        0
    }
}

impl Plan {
    pub(super) fn python_pairs(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        query: &str,
    ) -> Result<Vec<(usize, usize)>> {
        if !self.files.iter().any(|f| f.path.ends_with(".py")) && !query.contains(".test_") {
            return Ok(vec![]);
        }
        // A test can describe a property or class attribute in any language.
        // Gate on an indexed consumer plus a field name or matching assertion.
        let focus = self.limit >= 2 && !self.items.iter().any(|e| e.origin == Origin::Explicit);
        if focus {
            self.python_defaults(&query.to_ascii_lowercase());
        }
        let mut named = vec![];
        for word in query
            .split(|c: char| !c.is_ascii_alphanumeric() && !"_.".contains(c))
            .map(|w| w.trim_matches('.'))
            .filter(|w| w.contains(".test_"))
            .take(2)
        {
            let Some((prefix, name)) = word.rsplit_once('.') else {
                continue;
            };
            // A dotted prefix can be a module by itself, or module.Class.
            // Treat it as a module only for an exact, visible project path.
            let path = prefix.replace('.', "/");
            let (owner, qualified, module) = if allowed.contains(&format!("{path}.py")) {
                ("", name.to_owned(), path)
            } else {
                let (module, owner) = prefix.rsplit_once('.').unwrap_or(("", prefix));
                (owner, format!("{owner}::{name}"), module.replace('.', "/"))
            };
            let mut tests = index.db.prepare_cached(
                "SELECT s.id,s.first_line,s.last_line,f.path,f.digest FROM code_symbol s
                 JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND s.qualified=?2
                 AND s.kind='function' AND s.is_test=1 AND f.path LIKE '%.py'
                 AND (?3 = '' OR f.path = ?3 || '.py' OR f.path LIKE '%/' || ?3 || '.py')
                 ORDER BY f.path,s.first_line LIMIT 3",
            )?;
            let mut rows = tests.query(params![self.project, qualified, module])?;
            while let Some(row) = rows.next()? {
                let path: String = row.get(3)?;
                if !module.is_empty() && !Path::new(path.trim_end_matches(".py")).ends_with(&module)
                {
                    continue;
                }
                let Some(file) = self.file(allowed, &path, Some(&row.get::<_, String>(4)?))? else {
                    continue;
                };
                let start = row.get::<_, i64>(1)? as usize;
                let end = row.get::<_, i64>(2)? as usize;
                if start == 0
                    || start > end
                    || end > self.files[file].lines.len()
                    || end - start >= 96
                {
                    continue;
                }
                let seed = Seed {
                    file,
                    start,
                    end,
                    role: Role::Test,
                    origin: Origin::Companion,
                    symbol: qualified.clone(),
                    score: 170.,
                    confidence: 1.,
                };
                self.offer(&seed, start, end, seed.score);
                self.python_calls(index, allowed, row.get(0)?, owner, &seed)?;
                named.push(seed);
            }
        }
        if focus && let [test] = named.as_slice() {
            return self.property_pair(index, allowed, test);
        }
        Ok(vec![])
    }

    fn python_calls(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        id: i64,
        owner: &str,
        test: &Seed,
    ) -> Result<()> {
        let mut calls = index.db.prepare_cached(
            "SELECT name,receiver,line,target FROM code_call WHERE caller=?
             ORDER BY target IS NULL,line,col,name LIMIT 24",
        )?;
        let mut targets = index.db.prepare_cached(
            "SELECT s.qualified,s.first_line,s.last_line,f.path,f.digest FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.name=? AND s.kind='function'
             AND s.is_test=0 AND f.path LIKE '%.py' AND (?3 IS NULL OR s.id=?3)
             ORDER BY f.path,s.first_line LIMIT 33",
        )?;
        let mut sites = calls
            .query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as usize,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // A property access, subscription or constructor may not have an
        // explicit method call. Require both a test name and a use in its body.
        let body = &self.files[test.file].lines[test.start..test.end];
        let operation = test
            .symbol
            .rsplit("::")
            .next()
            .and_then(|name| name.strip_prefix("test_"))
            .unwrap_or_default();
        if operation == "init" {
            if let Some((class, _, line, _)) = sites.iter().find(|(name, _, _, _)| {
                name.starts_with(char::is_uppercase) && owner.ends_with(name)
            }) {
                sites.insert(0, ("__init__".into(), class.clone(), *line, None));
            }
        } else if operation == "getitem" && body.iter().any(|l| l.contains('[')) {
            sites.insert(0, ("__getitem__".into(), String::new(), test.start, None));
        } else if operation.len() >= 3
            && body.iter().any(|l| {
                l.split('.').skip(1).any(|s| {
                    s.strip_prefix(operation).is_some_and(|rest| {
                        !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '(')
                    })
                })
            })
        {
            sites.push((operation.to_owned(), String::new(), test.start, None));
        }
        let mut seen = HashSet::new();
        let mut offered = 0;
        for (name, receiver, line, resolved) in sites {
            if !(test.start..=test.end).contains(&line)
                || !seen.insert((name.clone(), receiver.clone(), resolved))
            {
                continue;
            }
            let mut candidates = targets.query(params![self.project, name, resolved])?;
            let mut choices = vec![];
            while let Some(r) = candidates.next()? {
                let symbol: String = r.get(0)?;
                let rank = affinity(owner, &receiver, &symbol);
                choices.push((
                    rank,
                    symbol,
                    r.get::<_, i64>(1)? as usize,
                    r.get::<_, i64>(2)? as usize,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ));
            }
            choices.retain(|c| allowed.contains(&c.4));
            choices.sort_unstable_by_key(|c| std::cmp::Reverse(c.0));
            let Some(best) = choices.first().map(|c| c.0) else {
                continue;
            };
            // A dynamic receiver sometimes leaves two plausible overloads.
            // Show both class declarations and method heads at lower priority.
            let tied = choices.iter().take_while(|c| c.0 == best).count();
            if choices.len() > 32
                || tied > 2
                || (tied == 2 && (receiver.is_empty() || name.len() < 4))
                || (tied == 1 && resolved.is_none() && best == 0 && !test.symbol.contains(&name))
            {
                continue;
            }
            for (_, symbol, start, end, path, hash) in choices.iter().take(tied) {
                let Some(file) = self.file(allowed, path, Some(hash))? else {
                    continue;
                };
                if *start == 0 || start > end || *end > self.files[file].lines.len() {
                    continue;
                }
                let seed = Seed {
                    file,
                    start: *start,
                    end: *end,
                    symbol: symbol.clone(),
                    role: Role::Definition,
                    origin: if resolved.is_some() {
                        Origin::Graph
                    } else {
                        Origin::Companion
                    },
                    score: if tied == 2 {
                        123.
                    } else if resolved.is_some() {
                        170.
                    } else {
                        145.
                    },
                    confidence: if resolved.is_some() { 1. } else { 0.7 },
                };
                if tied == 2
                    && let Some((class, _)) = symbol.split_once("::")
                {
                    let prefix = format!("class {class}");
                    let lines = &self.files[file].lines;
                    if let Some(n) = lines[..*start - 1].iter().rev().take(512).position(|s| {
                        s.trim_start()
                            .strip_prefix(&prefix)
                            .is_some_and(|tail| tail.starts_with(['(', ':']))
                    }) {
                        let header = *start - 1 - n;
                        self.offer(&seed, header, header, seed.score);
                    }
                }
                self.offer(&seed, *start, (*end).min(*start + 12), seed.score);
                offered += 1;
                if offered == 4 {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

// Inspect class attributes only in already verified production files. The
// grammar keeps examples inside comments and docstrings out of the matches.
fn defaults(source: &str) -> Vec<(String, usize, usize)> {
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_err()
    {
        return vec![];
    }
    let Some(tree) = parser.parse(source, None) else {
        return vec![];
    };
    let mut pairs = vec![];
    let mut cursor = tree.walk();
    for class in tree
        .root_node()
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "class_definition")
    {
        let Some(body) = class.child_by_field_name("body") else {
            continue;
        };
        let mut fields = HashMap::new();
        let mut walk = body.walk();
        for statement in body.named_children(&mut walk) {
            if statement.kind() != "expression_statement" {
                continue;
            }
            let Some(assign) = statement
                .named_child(0)
                .filter(|n| n.kind() == "assignment")
            else {
                continue;
            };
            let Some(left) = assign
                .child_by_field_name("left")
                .filter(|n| n.kind() == "identifier")
            else {
                continue;
            };
            if assign.child_by_field_name("right").is_some_and(|n| {
                matches!(
                    n.kind(),
                    "string" | "integer" | "float" | "true" | "false" | "none"
                ) && n.start_position().row == n.end_position().row
            }) {
                fields.insert(&source[left.byte_range()], left.start_position().row + 1);
            }
        }
        if fields.is_empty() {
            continue;
        }
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if n.kind() == "class_definition" {
                continue;
            }
            if n.kind() == "attribute"
                && let Some(attr) = n.child_by_field_name("attribute")
                && n.child_by_field_name("object")
                    .is_some_and(|o| &source[o.byte_range()] == "self")
                && !n
                    .parent()
                    .is_some_and(|p| p.child_by_field_name("left") == Some(n))
                && let Some(&decl) = fields.get(&source[attr.byte_range()])
            {
                pairs.push((
                    source[attr.byte_range()].to_owned(),
                    decl,
                    attr.start_position().row + 1,
                ));
            }
            let mut children = n.walk();
            stack.extend(n.named_children(&mut children));
        }
    }
    pairs
}

// An explicit override in the same test is stronger evidence than a
// neighboring assertion of the unmodified default. Only rank simple
// assignments whose value is repeated verbatim in the comparison.
fn asserts_override(body: &[String], field: &str) -> bool {
    let Some((check, setup)) = body.split_last() else {
        return false;
    };
    let Some((left, value)) = check
        .trim()
        .strip_prefix("assert ")
        .and_then(|s| s.split_once("=="))
    else {
        return false;
    };
    let attribute = |s: &str| {
        s.trim()
            .rsplit_once('.')
            .is_some_and(|(_, name)| name == field)
    };
    attribute(left)
        && !value.trim().is_empty()
        && setup
            .iter()
            .rev()
            .filter(|s| !s.trim_start().starts_with('#'))
            .filter_map(|s| s.split_once('='))
            .find(|(lhs, rhs)| attribute(lhs) && !rhs.starts_with('='))
            .is_some_and(|(_, rhs)| rhs.trim() == value.trim())
}

impl Plan {
    fn python_defaults(&mut self, query: &str) {
        let terms = query
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .collect::<HashSet<_>>();
        if terms.is_empty() {
            return;
        }
        let mut assertions = Vec::new();
        let mut scan = 512 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(24) {
            if !f.path.ends_with(".py") || !supplement::test_file(&f.path) {
                continue;
            }
            let mut matched = None;
            for (i, line) in f.lines.iter().enumerate() {
                scan = scan.saturating_sub(line.len() + 1);
                if scan == 0 {
                    break;
                }
                let text = line.trim_start();
                if let Some(name) = text.strip_prefix("def ") {
                    matched = name
                        .split('(')
                        .next()
                        .filter(|n| {
                            n.starts_with("test_")
                                && (terms.contains(n)
                                    || n.split('_')
                                        .skip(1)
                                        .any(|w| w.len() >= 4 && terms.contains(w)))
                        })
                        .map(|name| (name, i + 1));
                } else if let Some((name, start)) = matched
                    && text.starts_with("assert ")
                    && text.len() <= 512
                    && i + 1 - start < 96
                {
                    assertions.push((file, i + 1, name.to_owned(), start));
                }
            }
        }
        let mut remaining = 512 * 1024usize;
        for file in 0..self.files.len().min(24) {
            let f = &self.files[file];
            if !f.path.ends_with(".py")
                || supplement::test_file(&f.path)
                || !f.lines.iter().any(|s| s.contains("self."))
            {
                continue;
            }
            let size = f.lines.iter().map(|l| l.len() + 1).sum::<usize>();
            if size > remaining {
                continue;
            }
            remaining -= size;
            let mut pairs = defaults(&f.lines.join("\n"));
            // Require a consumer connected to an existing result. A generic
            // request for defaults should not introduce unrelated classes.
            pairs.retain(|(_, _, n)| {
                self.items
                    .iter()
                    .any(|e| e.file == file && (e.start..=e.end).contains(n))
            });
            pairs.sort_unstable_by_key(|(_, _, n)| *n);
            for (name, decl, read) in pairs.into_iter().take(6) {
                let matching = assertions
                    .iter()
                    .filter(|(f, n, _, _)| {
                        let text = &self.files[*f].lines[*n - 1];
                        text.split('.').skip(1).any(|s| {
                            s.split(|c: char| !c.is_alphanumeric() && c != '_').next()
                                == Some(name.as_str())
                        })
                    })
                    .max_by_key(|(f, n, test, start)| {
                        let named = test.split('_').any(|part| part == name)
                            || test.ends_with(&format!("_{name}"));
                        (
                            named,
                            asserts_override(&self.files[*f].lines[*start..*n], &name),
                        )
                    });
                if matching.is_none() && !terms.contains(name.as_str()) {
                    continue;
                }
                if let Some(&(f, n, _, start)) = matching {
                    let overridden = asserts_override(&self.files[f].lines[start..n], &name);
                    let seed = Seed {
                        file: f,
                        start: n,
                        end: n,
                        symbol: name.clone(),
                        role: Role::Test,
                        origin: Origin::Companion,
                        score: if overridden { 170. } else { 140. },
                        confidence: 1.,
                    };
                    let begin = if overridden && n - start <= 12 {
                        start
                    } else {
                        n.saturating_sub(4).max(start)
                    };
                    self.offer(&seed, begin, n, seed.score);
                }
                for (n, role) in [(decl, Role::Write), (read, Role::Read)] {
                    let seed = Seed {
                        file,
                        start: n,
                        end: n,
                        symbol: name.clone(),
                        role,
                        origin: Origin::Companion,
                        score: 137.,
                        confidence: 1.,
                    };
                    self.offer(&seed, n, n, seed.score);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn distinguish_receivers_and_test_class_hints() {
        assert!(
            affinity("TestRecordParser", "self.parser", "RecordParser::parse")
                > affinity("TestRecordParser", "self.parser", "Parser::parse")
        );
        assert_eq!(affinity("TestWriter", "self.writer", "Reader::write"), 0);
        assert_eq!(affinity("TestWriter", "self.writer", "write"), 0);
    }

    #[test]
    fn pair_only_class_defaults_and_real_reads() {
        let src = r#"class Settings:
    mode: str = "safe"
    def emit(self):
        """example self.mode"""
        self.mode = "fast"
        return encode(self.mode)
    class Nested:
        def ignore(self):
            return self.mode
class Other:
    def ignore(self):
        return self.mode
"#;
        assert_eq!(defaults(src), [("mode".into(), 2, 6)]);
    }

    fn indexed(
        files: &[(&str, &str)],
    ) -> Result<(tempfile::TempDir, rusqlite::Connection, String)> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        for (path, body) in files {
            if let Some(parent) = root.join(path).parent() {
                fs::create_dir_all(parent)?;
            }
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
        let project = root.to_str().unwrap().to_owned();
        CodeIndex::new(&db, &project).refresh()?;
        Ok((tmp, db, project))
    }

    fn plan(project: &str) -> Plan {
        Plan {
            head: None,
            id: "python".into(),
            project: project.into(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: 8,
            semantic: false,
            offline: false,
        }
    }

    #[test]
    fn exact_test_name_can_pair_a_default_with_a_verified_read() {
        for (test, expected) in [("test_custom_mode", true), ("test_custom_modes", false)] {
            let mut p = plan("");
            for (path, text) in [
                (
                    "reader.py",
                    "class Reader:\n    mode = 1\n    def emit_frame(self):\n        return self.mode",
                ),
                (
                    "tests/test_reader.py",
                    "def test_custom_mode():\n    reader.mode = 2\n    assert reader.mode == 2",
                ),
            ] {
                p.files.push(File {
                    path: path.into(),
                    hash: String::new(),
                    lines: text.lines().map(str::to_owned).collect(),
                });
            }
            let read = Seed {
                file: 0,
                start: 4,
                end: 4,
                symbol: "emit_frame".into(),
                role: Role::Read,
                origin: Origin::Companion,
                score: 1.,
                confidence: 1.,
            };
            p.offer(&read, 4, 4, read.score);
            p.python_defaults(&format!(
                "which default does emit_frame read and {test} override?"
            ));
            assert_eq!(
                p.items.iter().any(|e| e.file == 0 && e.start == 2),
                expected
            );
            assert_eq!(p.items.iter().any(|e| e.file == 1 && e.end == 3), expected);
        }
    }

    #[test]
    fn verified_property_needs_no_instruction_phrase() -> Result<()> {
        let (_tmp, db, project) = indexed(&[
            (
                "tests/test_reader.py",
                "class TestReader:\n    def test_value(self):\n        x = Reader()\n        assert x.value == 1\n",
            ),
            (
                "reader.py",
                "class Reader:\n    @property\n    def value(self):\n        return 1\n",
            ),
        ])?;
        let index = CodeIndex::new(&db, &project);
        let allowed = visible(&project)?;
        for query in [
            "TestReader.test_value",
            "查看 TestReader.test_value",
            "verificar TestReader.test_value",
        ] {
            let mut p = plan(&project);
            let pair = p.python_pairs(&index, &allowed, query)?;
            assert!(
                pair.iter()
                    .any(|&(f, n)| p.files[f].path == "reader.py" && n == 4),
                "{query}"
            );
        }
        Ok(())
    }

    #[test]
    fn module_function_is_not_a_test_class() -> Result<()> {
        let (_tmp, db, project) = indexed(&[
            (
                "tests/test_reader.py",
                "from reader import read_data\ndef test_read_data_ok():\n    assert read_data()\n",
            ),
            ("reader.py", "def read_data():\n    return True\n"),
        ])?;
        let index = CodeIndex::new(&db, &project);
        let allowed = visible(&project)?;
        let mut p = plan(&project);
        p.python_pairs(&index, &allowed, "tests.test_reader.test_read_data_ok")?;
        let order = p.order();
        for (path, n) in [("tests/test_reader.py", 3), ("reader.py", 1)] {
            assert!(
                order
                    .iter()
                    .any(|&(f, line)| p.files[f].path == path && line == n),
                "{path}"
            );
        }
        Ok(())
    }

    #[test]
    fn override_must_match_the_last_assignment_and_attribute() {
        let body =
            |change: &str| ["cfg.kind = 10", change, "assert result.kind == 10"].map(str::to_owned);
        assert!(asserts_override(&body("cfg.other = 5"), "kind"));
        assert!(!asserts_override(&body("cfg.kind = 11"), "kind"));
        assert!(!asserts_override(&body("# cfg.other = 10"), "other"));
        assert!(!asserts_override(
            &["cfg.kind == 10", "assert obj.kind == 10"].map(str::to_owned),
            "kind"
        ));
    }

    #[test]
    fn named_python_test_survives_earlier_same_name_modules() -> Result<()> {
        let body =
            "class TestReader:\n    def test_value(self):\n        assert Reader().value() == 1\n";
        let (_tmp, db, project) = indexed(&[
            ("tests/test_a.py", body),
            ("tests/test_b.py", body),
            ("tests/test_c.py", body),
            ("tests/test_z.py", body),
            (
                "reader.py",
                "class Reader:\n    def value(self):\n        return 1\n",
            ),
        ])?;
        let index = CodeIndex::new(&db, &project);
        let allowed = visible(&project)?;
        let mut p = plan(&project);
        p.python_pairs(&index, &allowed, "tests.test_z.TestReader.test_value")?;
        assert!(
            p.files.iter().any(|f| f.path == "tests/test_z.py"),
            "{:?}",
            p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn hidden_same_name_methods_do_not_create_a_false_tie() -> Result<()> {
        let (_tmp, db, project) = indexed(&[
            (
                "tests/test_reader.py",
                "class TestReader:\n    def test_value(self):\n        assert Reader().value() == 1\n",
            ),
            (
                "reader.py",
                "class Reader:\n    def value(self):\n        return 1\n",
            ),
            (
                "other.py",
                "class Other:\n    def value(self):\n        return 2\n",
            ),
            (
                "extra.py",
                "class Extra:\n    def value(self):\n        return 3\n",
            ),
        ])?;
        let index = CodeIndex::new(&db, &project);
        let mut allowed = visible(&project)?;
        allowed.remove("other.py");
        allowed.remove("extra.py");
        let mut p = plan(&project);
        p.python_pairs(&index, &allowed, "tests.test_reader.TestReader.test_value")?;
        assert!(
            p.files.iter().any(|f| f.path == "reader.py"),
            "{:?}",
            p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        );
        assert!(
            !p.files
                .iter()
                .any(|f| f.path == "other.py" || f.path == "extra.py")
        );
        Ok(())
    }
}
