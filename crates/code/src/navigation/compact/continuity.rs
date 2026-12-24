//! Recover function boundaries after ranking. Only use symbols from the exact
//! indexed file version already admitted to this plan.
use super::*;

// A path component shared by several tests (e.g. "lib.rs" in "src/lib.rs")
// is weaker evidence than the actual input under test.
pub(super) fn matches_input(line: &str, query: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || "_./*-".contains(c);
    line.split('"').skip(1).step_by(2).any(|lit| {
        lit.len() >= 3
            && query
                .match_indices(&lit.to_ascii_lowercase())
                .any(|(i, _)| {
                    !query[..i].ends_with(part) && !query[i + lit.len()..].starts_with(part)
                })
    })
}

impl Plan {
    pub(super) fn continuous_order(
        &self,
        index: &CodeIndex<'_>,
        query: &str,
    ) -> Result<Vec<(usize, usize)>> {
        let order = self.order();
        let positions = order
            .iter()
            .enumerate()
            .map(|(rank, &loc)| (loc, rank))
            .collect::<HashMap<_, _>>();
        let mut blocks = HashMap::new();
        let mut defer = HashSet::new();
        let mut suites = vec![];
        let terms = supplement::words(query);
        let mut find = index.db.prepare_cached(
            "SELECT s.first_line,s.last_line,s.is_test,s.name FROM code_symbol s
             JOIN code_file f ON s.file=f.id WHERE f.project=? AND f.path=? AND f.digest=?
             AND s.kind='function' AND s.last_line-s.first_line BETWEEN 1 AND 31
             ORDER BY s.first_line,s.last_line LIMIT 512",
        )?;
        let mut visited = HashSet::new();
        for &(file, _) in &order {
            if !visited.insert(file) {
                continue;
            }
            let f = &self.files[file];
            let mut rows = find.query(params![self.project, f.path, f.hash])?;
            while let Some(row) = rows.next()? {
                let start = row.get::<_, i64>(0)? as usize;
                let end = row.get::<_, i64>(1)? as usize;
                if start == 0 || end < start || end > f.lines.len() {
                    continue;
                }
                let Some(rank) = (start..=end)
                    .filter_map(|n| positions.get(&(file, n)))
                    .copied()
                    .min()
                else {
                    continue;
                };
                let test: bool = row.get(2)?;
                let lines = &f.lines[start - 1..end];
                if lines.iter().any(|s| s.len() > 512)
                    || lines.iter().map(String::len).sum::<usize>() > 1600
                {
                    continue;
                }
                // Count nearby *ranked* hits, not every line in the long tail.
                let count = (start..=end)
                    .filter(|n| positions.get(&(file, *n)).is_some_and(|p| *p < rank + 128))
                    .count();
                if test {
                    let matched = lines.iter().any(|s| matches_input(s, query));
                    let named = row
                        .get::<_, String>(3)?
                        .split('_')
                        .filter(|word| {
                            word.len() >= 4 && terms.contains(&word.to_ascii_lowercase())
                        })
                        .count();
                    suites.push((
                        !matched,
                        std::cmp::Reverse(named.min(2)),
                        rank,
                        file,
                        start,
                        end,
                        count,
                    ));
                } else if count + 2 >= lines.len()
                    || (lines.len() <= 16 && count * 2 >= lines.len())
                {
                    blocks.insert(rank, (start, end));
                }
            }
        }
        // Favor literal matches, then test names, then the original rank.
        // Protect dense early hits even when the question paraphrases a test.
        suites.sort_unstable();
        for (i, (_, _, rank, file, start, end, count)) in suites.into_iter().enumerate() {
            if i < 3 || (rank < 128 && count * 2 > end - start) {
                blocks.insert(rank, (start, end));
            } else if rank > 24 {
                defer.extend((start..=end).map(|m| (file, m)));
            }
        }
        // Delay isolated punctuation, comments and declarations in favor of
        // connected code. Never discard a candidate from later pages.
        for (rank, &(file, n)) in order.iter().enumerate() {
            if rank < 48 || blocks.contains_key(&rank) {
                continue;
            }
            let isolated = [n - 1, n + 1]
                .iter()
                .all(|&m| positions.get(&(file, m)).is_none_or(|&i| i > rank + 96));
            if isolated {
                let line = self.files[file].lines[n - 1].trim();
                if ["//", "#", "use ", "pub use ", "fn ", "pub fn "]
                    .iter()
                    .any(|p| line.starts_with(p))
                    || !line.contains(['(', '=', '.'])
                {
                    defer.insert((file, n));
                }
            }
        }
        // Keep the hit ahead of its surrounding block for very small caps.
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut later = vec![];
        for (rank, &(file, n)) in order.iter().enumerate() {
            if seen.insert((file, n)) {
                if defer.contains(&(file, n)) {
                    later.push((file, n))
                } else {
                    out.push((file, n))
                }
            }
            if let Some(&(start, end)) = blocks.get(&rank) {
                for m in start..=end {
                    if seen.insert((file, m)) {
                        out.push((file, m))
                    }
                }
            }
        }
        out.extend(later);
        Ok(join_close(
            defer_repeats(out, &self.files, query),
            &self.files,
        ))
    }
}

// A second range costs the JSON boundary, coordinates and an opaque handle.
// Bridge only short, inexpensive gaps in the verified source, without
// changing the priority of either anchor.
fn join_close(order: Vec<(usize, usize)>, files: &[File]) -> Vec<(usize, usize)> {
    let mut seen = HashSet::new();
    let mut joined = Vec::with_capacity(order.len());
    for (file, n) in order {
        if !seen.insert((file, n)) {
            continue;
        }
        joined.push((file, n));
        let lines = &files[file].lines;
        for forward in [false, true] {
            for distance in 1..=6 {
                let m = if forward {
                    n + distance
                } else {
                    n.saturating_sub(distance)
                };
                if m == 0 || m > lines.len() {
                    break;
                }
                if seen.contains(&(file, m)) {
                    if distance > 1 {
                        let a = n.min(m);
                        let b = n.max(m);
                        let gap = &lines[a..b - 1];
                        if gap.iter().map(String::len).sum::<usize>() <= 160
                            && token_count(&gap.join("\n")) <= 24
                        {
                            for line in a + 1..b {
                                seen.insert((file, line));
                                joined.push((file, line));
                            }
                        }
                    }
                    break;
                }
            }
        }
    }
    joined
}

// Collapse only the first simple string for comparison. Preserve the rest
// of the assertion, including predicates, flags and expected values.
fn assertion_shape(line: &str) -> Option<(&str, &str)> {
    let (prefix, rest) = line.split_once('"')?;
    let (literal, suffix) = rest.split_once('"')?;
    (literal.len() >= 3 && !literal.contains('\\')).then_some((prefix, suffix))
}

// Table-driven tests can produce dozens of isolated assertions with the
// same predicate. Keep two examples and any exact input in rank order.
// Restore each deferred line as soon as its surrounding block is selected.
fn defer_repeats(
    mut order: Vec<(usize, usize)>,
    files: &[File],
    query: &str,
) -> Vec<(usize, usize)> {
    let positions = order
        .iter()
        .enumerate()
        .map(|(rank, &loc)| (loc, rank))
        .collect::<HashMap<_, _>>();
    let mut groups = HashMap::<_, Vec<_>>::new();
    for (rank, &(file, n)) in order.iter().enumerate() {
        let line = files[file].lines[n - 1].trim();
        if line.len() > 512
            || !supplement::assertion_covers(&files[file].lines, n)
            || matches_input(line, query)
        {
            continue;
        }
        let next = [n - 1, n + 1]
            .iter()
            .filter_map(|&m| positions.get(&(file, m)))
            .copied()
            .min()
            .unwrap_or(order.len());
        if next > rank + 32
            && let Some(shape) = assertion_shape(line)
        {
            groups.entry((file, shape)).or_default().push((rank, next));
        }
    }
    let mut ranks = (0..order.len()).collect::<Vec<_>>();
    for group in groups.values().filter(|g| g.len() >= 6) {
        for &(rank, next) in &group[2..] {
            ranks[rank] = next;
        }
    }
    order.sort_by_key(|loc| ranks[positions[loc]]);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_must_match_the_whole_path() {
        assert!(matches_input(
            "assert!(ok(\"SRC/读.rs\"));",
            "匹配src/读.rs文件"
        ));
        assert!(!matches_input(
            "assert!(ok(\"lib.rs\"));",
            "check src/lib.rs"
        ));
        assert!(!matches_input("assert!(ok(\"a.rs\"));", "check a.rs.bak"));
    }

    #[test]
    fn cheap_bridges_deduplicate_and_skip_expensive_or_distant_gaps() {
        let mut f = File {
            path: "a.rs".into(),
            hash: String::new(),
            lines: vec!["}".into(); 18],
        };
        f.lines[4] = "中文".repeat(24);
        let order = join_close(vec![(0, 4), (0, 1), (0, 3), (0, 6), (0, 18)], &[f]);
        assert_eq!(order, [(0, 4), (0, 1), (0, 2), (0, 3), (0, 6), (0, 18)]);
    }

    #[test]
    fn repetitive_assertions_stay_available_after_distinct_inputs_and_predicates() {
        let mut lines = vec![String::new(); 39];
        for (i, input) in [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
        ]
        .iter()
        .enumerate()
        {
            lines[i * 3] = format!(r#"assert!(check("{input}").ok());"#);
        }
        lines[12] = r#"assert!(check("five").failed());"#.into();

        let other = File {
            path: "other.rs".into(),
            hash: String::new(),
            lines: lines.clone(),
        };
        let file = File {
            path: "lib.rs".into(),
            hash: String::new(),
            lines,
        };
        let mut order = (0..9).map(|i| (0, i * 3 + 1)).collect::<Vec<_>>();
        order.push((1, 1));
        order.extend((1..=33).map(|i| (1, i + 1)));
        order.push((0, 8));
        let result = defer_repeats(order, &[file, other], "test four");
        assert_eq!(&result[..5], &[(0, 1), (0, 4), (0, 10), (0, 13), (1, 1)]);
        assert_eq!(
            &result[result.len() - 6..],
            &[(0, 7), (0, 8), (0, 16), (0, 19), (0, 22), (0, 25)]
        );
        assert!(assertion_shape(r#"assert_eq!("a\"bc", result);"#).is_none());
    }

    #[test]
    fn indexed_test_body_requires_a_matching_revision() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_file(id,path,project,digest);
            CREATE TABLE code_symbol(file,first_line,last_line,is_test,name,kind);
            INSERT INTO code_file VALUES(1,'tests.rs','repo','current');
            INSERT INTO code_symbol VALUES(1,1,4,1,'read_case','function');",
        )?;
        let index = CodeIndex::new(&db, "repo");
        let mut plan = Plan {
            head: None,
            project: "repo".into(),
            id: "sample".into(),
            files: vec![File {
                path: "tests.rs".into(),
                hash: "current".into(),
                lines: [
                    "fn read_case() {",
                    "    let f = open();",
                    "    assert!(f.read(\"a.rs\"));",
                    "}",
                ]
                .map(str::to_owned)
                .to_vec(),
            }],
            items: vec![Evidence {
                file: 0,
                start: 3,
                end: 3,
                symbol: "read".into(),
                role: Role::Test,
                origin: Origin::Search,
                confidence: 1.,
                score: 100.,
                cost: 10,
            }],
            trace_items: vec![],
            limit: 1,
            semantic: false,
            offline: false,
        };
        let order = plan.continuous_order(&index, "test a.rs")?;
        assert_eq!(order, [(0, 3), (0, 1), (0, 2), (0, 4)]);
        let page = plan.page(Budget::new(Some(256), Some(512))?, &order)?;
        let range = &page.entries[0].ranges[0];
        assert_eq!((range.start, range.end), (1, 4));
        assert_eq!(token_count(&range.handle), 14);
        plan.files[0].hash = "changed".into();
        assert_eq!(plan.continuous_order(&index, "test a.rs")?, [(0, 3)]);
        Ok(())
    }
}
