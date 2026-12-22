//! Rank likely edit sites in verified files for issue-style requests.
//! These are navigation hints, never persisted as graph facts.
use super::{candidates::Seed, *};

struct Issue {
    heading_words: HashSet<String>,
    title: HashSet<String>,
    terms: HashSet<String>,
    called: HashSet<String>,
    operators: Vec<String>,
}

fn key(s: &str) -> String {
    s.replace('_', "").to_ascii_lowercase()
}

pub(super) fn report(q: &str) -> bool {
    q.contains('\n') && q.len() >= 160
}

pub(super) fn requested(q: &str) -> bool {
    Issue::new(q).is_some()
}

impl Issue {
    fn new(q: &str) -> Option<Self> {
        let heading = q.lines().next()?.trim();
        let lower = heading.to_ascii_lowercase();
        if !report(q)
            && !lower
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|s| {
                    matches!(
                        s,
                        "fix"
                            | "bug"
                            | "fails"
                            | "broken"
                            | "regression"
                            | "incorrect"
                            | "wrong"
                            | "crash"
                            | "panic"
                    )
                })
            && !["修复", "报错", "崩溃", "异常"]
                .iter()
                .any(|s| heading.contains(s))
        {
            return None;
        }
        let operators = heading
            .split(|c: char| !"=<>!&|+-*/%".contains(c))
            .filter(|s| (2..=4).contains(&s.len()) && !matches!(*s, "--" | "//" | "**"))
            .take(4)
            .map(str::to_owned)
            .collect();
        let heading_words = supplement::words(heading);
        let mut title = heading_words.clone();
        title.extend(supplement::words(&crate::search::terms(heading)));
        let called = q
            .match_indices('(')
            .filter_map(|(i, _)| {
                let name = q[..i]
                    .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()?;
                (name.len() >= 4).then(|| key(name))
            })
            .collect();
        Some(Self {
            heading_words,
            title,
            operators,
            terms: supplement::words(q),
            called,
        })
    }

    fn score(&self, name: &str, qualified: &str) -> usize {
        let raw = name.trim_matches('_').to_ascii_lowercase();
        let compact = key(&raw);
        let parts = crate::search::terms(qualified);
        let mut score = match name {
            "__eq__" | "__ne__"
                if self.title.contains("equality") || self.title.contains("equal") =>
            {
                16
            }
            "__hash__" if self.title.contains("hashing") || self.title.contains("hash") => 16,
            _ => 0,
        };
        // Splitting write_usage should not promote every unrelated write method.
        if self.heading_words.contains(&raw) || self.heading_words.contains(&compact) {
            score += 12;
        }
        if self.called.contains(&compact) {
            score += 8;
        }
        if raw.contains('_') && self.terms.contains(&raw) {
            score += 5;
        }
        // Match compound identifiers even when the heading only names a type
        // and the implementation is a predicate or an accessor.
        let words: Vec<_> = parts.split_whitespace().collect();
        if words
            .windows(2)
            .any(|pair| self.title.contains(&pair.concat()))
        {
            score += 14;
        }
        score
            + words
                .iter()
                .filter(|w| self.title.contains(**w))
                .count()
                .min(3)
                * 3
    }

    fn has_operator(&self, line: &str) -> bool {
        !self.operators.is_empty()
            && line
                .split(|c: char| !"=<>!&|+-*/%".contains(c))
                .any(|token| self.operators.iter().any(|op| op == token))
    }

    fn relevance(&self, line: &str) -> usize {
        let operator = self.has_operator(line);
        usize::from(operator) * 18
            + line
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|s| s.len() >= 4)
                .map(|s| {
                    let token = s.to_ascii_lowercase();
                    if self.title.contains(&token) {
                        3
                    } else if self.terms.contains(&token) {
                        1
                    } else {
                        0
                    }
                })
                .sum::<usize>()
                .min(8)
    }
}

impl Plan {
    pub(super) fn repair(
        &mut self,
        index: &CodeIndex<'_>,
        q: &str,
        report: &str,
        seeds: &[Seed],
        allowed: &HashSet<String>,
    ) -> Result<()> {
        if std::env::var("MEMORA_REPAIR_SLICES").as_deref() == Ok("0") {
            return Ok(());
        }
        let Some(issue) = Issue::new(q) else {
            return Ok(());
        };
        self.diagnostic_types(report);
        let mut stmt = index.db.prepare_cached(
            "SELECT s.name, s.qualified, s.first_line, s.last_line,s.id FROM code_file f
             JOIN code_symbol s ON s.file=f.id
             WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.is_test=0
             AND s.kind IN ('function','method') ORDER BY s.id LIMIT 512",
        )?;
        let mut ranked = Vec::new();
        let mut predicates = Vec::new();
        let mut budget = 768 * 1024usize;
        for (file, f) in self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| super::super::category(&f.path) == "code")
            .take(12)
        {
            let mut predicates_in_file = 0;
            let mut rows = stmt.query(params![self.project, f.path, f.hash])?;
            while let Some(row) = rows.next()? {
                let start = row.get::<_, u32>(2)? as usize;
                let end = row.get::<_, u32>(3)? as usize;
                if start == 0 || end <= start || end > f.lines.len() || end - start > 300 {
                    continue;
                }
                let name: String = row.get(0)?;
                let mut weight = issue.score(&name, &row.get::<_, String>(1)?);
                let rank = seeds
                    .iter()
                    .take(12)
                    .position(|s| s.file == file && (start..=end).contains(&s.start));
                if weight == 0 && rank.is_none() && issue.operators.is_empty() {
                    continue;
                }
                let lines = &f.lines[start - 1..end];
                let bytes = lines.iter().map(|l| l.len() + 1).sum::<usize>();
                if bytes > 24 * 1024 || bytes > budget {
                    continue;
                }
                budget -= bytes;
                // Include the head of the search ranking even for a behavioural
                // report that never mentions a specific implementation symbol.
                if let Some(i) = rank {
                    weight += 8usize.saturating_sub(i);
                }
                // Operators disappear from the lexical index. Keep a bounded
                // window around the actual comparison, even in a helper whose
                // name was absent from the report.
                if !issue.operators.is_empty()
                    && predicates.len() < 6
                    && predicates_in_file < 2
                    && let Some(offset) = lines.iter().position(|l| {
                        let code = l.trim_start();
                        ["if ", "if(", "elif ", "while ", "return "]
                            .iter()
                            .any(|s| code.starts_with(s))
                            && issue.has_operator(code)
                    })
                {
                    predicates_in_file += 1;
                    predicates.push(Seed {
                        file,
                        start: (start + offset).saturating_sub(2).max(start),
                        end: (start + offset + 3).min(end),
                        symbol: name.clone(),
                        origin: Origin::Companion,
                        role: Role::Read,
                        confidence: 1.,
                        score: 201.,
                    });
                }
                let relevance = lines
                    .iter()
                    .filter(|l| !l.trim_start().starts_with(['#', '/']))
                    .map(|l| issue.relevance(l))
                    .max()
                    .unwrap_or_default();
                weight += relevance;
                if weight >= 6 {
                    ranked.push((
                        weight,
                        row.get::<_, i64>(4)?,
                        Seed {
                            file,
                            start,
                            end,
                            symbol: name,
                            origin: Origin::Companion,
                            role: Role::Definition,
                            confidence: 1.,
                            score: 0.,
                        },
                    ));
                }
            }
        }
        for seed in predicates {
            self.offer(&seed, seed.start, seed.end, seed.score);
        }
        ranked.sort_by_key(|(weight, ..)| std::cmp::Reverse(*weight));
        // A class name can match every method. Reserve room for delegated
        // work in other files when no method is explicitly requested.
        let mut counts = HashMap::new();
        ranked.retain(|(_, _, seed)| {
            let count = counts.entry(seed.file).or_insert(0);
            *count += 1;
            *count <= 3
                || issue
                    .heading_words
                    .contains(&seed.symbol.to_ascii_lowercase())
        });
        // Keep case-sensitive type names from the entire bounded report.
        // In particular a diagnosis can follow a long reproduction.
        let names: HashSet<_> = report
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| s.len() >= 4 && s.starts_with(char::is_uppercase))
            .collect();
        // Give one of the three cross-file slots to a type named in the
        // report and reached by a resolved call from a top repair site.
        let mut seen = HashSet::new();
        if self.limit >= 2 && !names.is_empty() {
            let names = serde_json::to_string(&names)?;
            for (_, id, seed) in ranked.iter().take(3) {
                if let Some(target) = self.named_dependency(index, &names, *id, seed, allowed)? {
                    seen.insert(target);
                    break;
                }
            }
        }
        // A named entry point may delegate to a helper in a different module.
        // Only follow resolved edges, and recheck the destination digest.
        let mut callees = index.db.prepare_cached(
            "SELECT f.path,f.digest,s.name,s.first_line,s.last_line,c.line,coalesce(c.confidence,0.55)
             FROM code_call c JOIN code_symbol s ON s.id=c.target
             JOIN code_file f ON f.id=s.file
             WHERE c.caller=?1 AND f.project=?2 AND f.path!=?3 AND s.is_test=0
             ORDER BY c.line,c.col,s.id LIMIT 8",
        )?;
        for (_, id, seed) in ranked.iter().take(3) {
            let mut rows = callees.query(params![id, self.project, self.files[seed.file].path])?;
            while let Some(row) = rows.next()? {
                let path: String = row.get(0)?;
                let name: String = row.get(2)?;
                let start = row.get::<_, u32>(3)? as usize;
                let end = row.get::<_, u32>(4)? as usize;
                let line = row.get::<_, u32>(5)? as usize;
                if !(seed.start..=seed.end).contains(&line)
                    || start == 0
                    || end < start
                    || super::super::category(&path) != "code"
                    || ranked
                        .iter()
                        .take(6)
                        .any(|(_, _, s)| self.files[s.file].path == path && s.start == start)
                    || seen.len() >= 3
                    || seen.contains(&(path.clone(), start))
                {
                    continue;
                }
                let Some(file) = self.file(allowed, &path, Some(&row.get::<_, String>(1)?))? else {
                    continue;
                };
                if end > self.files[file].lines.len() {
                    continue;
                }
                seen.insert((path, start));
                let target = Seed {
                    file,
                    start,
                    end,
                    symbol: name,
                    origin: Origin::Graph,
                    role: Role::Definition,
                    confidence: row.get::<_, f32>(6)?.clamp(0., 1.),
                    score: 142.,
                };
                self.offer(seed, line, line, 142.);
                self.offer(&target, start, end.min(start + 14), target.score);
            }
        }
        if self::report(report) {
            let wrappers: Vec<_> = ranked
                .iter()
                .take(16)
                .map(|(_, _, s)| s)
                .filter(|s| s.end - s.start < 70)
                .collect();
            self.edit_sites(index, report, allowed, &wrappers)?;
        }
        for (i, (weight, _, mut seed)) in ranked.into_iter().take(6).enumerate() {
            let score = 155. + weight.min(32) as f32 * 2. - i as f32 * 7.;
            seed.score = score;
            let lines = &self.files[seed.file].lines[seed.start - 1..seed.end];
            if lines.len() <= 28
                || (lines.len() <= 60
                    && weight >= 20
                    && issue
                        .heading_words
                        .contains(&seed.symbol.to_ascii_lowercase()))
            {
                self.offer(&seed, seed.start, seed.end, score);
                continue;
            }
            let ranges = slice(
                &issue,
                lines,
                Path::new(&self.files[seed.file].path),
                &seed.symbol,
            );
            self.offer(&seed, seed.start, seed.start, score - 2.);
            for (start, end) in ranges {
                self.offer(&seed, seed.start + start, seed.start + end, score);
            }
        }
        Ok(())
    }

    // A diagnostic may quote the exact generic type of a field without
    // naming its declaration. Follow it back to annotations and their imports
    // in the verified candidate files, including module-level type aliases.
    fn diagnostic_types(&mut self, report: &str) {
        let expressions = report
            .match_indices(['[', '<'])
            .filter_map(|(at, open)| {
                let name = report[..at]
                    .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()?;
                if name.len() < 4 || !name.starts_with(char::is_uppercase) {
                    return None;
                }
                let close = if open == "[" { ']' } else { '>' };
                let (args, _) = report[at + 1..].split_once(close)?;
                if args.is_empty() || args.len() > 120 || args.contains(['\n', '[', '<']) {
                    return None;
                }
                Some((name, &report[at - name.len()..=at + 1 + args.len()]))
            })
            .take(4)
            .collect::<Vec<_>>();
        if expressions.is_empty() {
            return;
        }
        let mut sites = Vec::new();
        let mut bytes = 512 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(16) {
            if super::super::category(&f.path) != "code" {
                continue;
            }
            let mut imports = HashMap::new();
            for (i, line) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(line.len() + 1);
                if bytes == 0 || sites.len() >= 8 {
                    break;
                }
                let code = line.trim_start();
                if code.len() > 512 || code.starts_with(['#', '/']) {
                    continue;
                }
                for &(name, expr) in &expressions {
                    if (code.starts_with("import ") || code.starts_with("from "))
                        && code
                            .split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|w| w == name)
                    {
                        imports.insert(name, i + 1);
                    }
                    if let Some((prefix, _)) = code.split_once(expr)
                        && prefix.trim_end().ends_with([':', '=', '>'])
                    {
                        sites.push((file, i + 1, name, imports.get(name).copied()));
                        break;
                    }
                }
            }
        }
        for (file, line, name, import) in sites {
            let seed = Seed {
                file,
                start: line,
                end: line,
                symbol: name.into(),
                origin: Origin::Companion,
                role: Role::Definition,
                score: 182.,
                confidence: 1.,
            };
            self.offer(&seed, line.saturating_sub(1).max(1), line + 1, seed.score);
            if let Some(n) = import {
                self.offer(&seed, n, n, seed.score - 10.);
            }
        }
    }

    fn named_dependency(
        &mut self,
        index: &CodeIndex<'_>,
        names: &str,
        id: i64,
        seed: &Seed,
        allowed: &HashSet<String>,
    ) -> Result<Option<(String, usize)>> {
        // Filter by the enclosing type and keep one call per method before
        // limiting candidates. Repeated calls must not crowd out a later match.
        // Start with the small set of callers. An unconstrained join can
        // make SQLite walk every symbol in the project via incoming edges.
        let mut edges = index.db.prepare_cached(
            "WITH entry AS (
                SELECT s.id,s.file,s.first_line,s.last_line FROM code_symbol s
                JOIN code_file f ON f.id=s.file
                WHERE s.id=?1 AND f.project=?2 AND f.path=?3 AND f.digest=?4
             ), local AS (
                SELECT s.id,max(coalesce(c.confidence,0.55)) AS confidence FROM entry e
                JOIN code_call c ON c.caller=e.id JOIN code_symbol s ON s.id=c.target
                WHERE s.file=e.file AND s.id!=e.id AND s.is_test=0
                  AND c.line BETWEEN e.first_line AND e.last_line
                GROUP BY s.id ORDER BY min(c.line),s.id LIMIT 8
             ), roots(id,confidence) AS (SELECT id,1.0 FROM entry UNION ALL SELECT * FROM local),
             matches AS (
                SELECT f.path,f.digest,s.first_line,s.last_line,t.name,c.line,
                       min(r.confidence,coalesce(c.confidence,0.55)) AS confidence,
                       t.first_line AS start,t.last_line AS end,r.id!=?1 AS indirect,c.col,s.id,
                       row_number() OVER (PARTITION BY s.id ORDER BY r.id!=?1,c.line,c.col,
                           t.last_line-t.first_line,t.id) AS occurrence
                FROM roots r CROSS JOIN code_symbol src ON src.id=r.id
                CROSS JOIN code_call c ON c.caller=r.id CROSS JOIN code_symbol s ON s.id=c.target
                CROSS JOIN code_file f ON f.id=s.file
                CROSS JOIN code_symbol t INDEXED BY code_by_qualified ON t.file=s.file
                  AND t.qualified=substr(s.qualified,1,length(s.qualified)-length(s.name)-2)
                WHERE f.project=?2 AND f.path!=?3 AND s.is_test=0
                  AND c.line BETWEEN src.first_line AND src.last_line
                  AND t.kind='type' AND t.is_test=0 AND t.name IN (SELECT value FROM json_each(?5))
                  AND s.qualified=t.qualified||'::'||s.name
                  AND s.kind IN ('function','method')
                  AND ((t.first_line<=s.first_line AND t.last_line>=s.last_line)
                       OR (f.path GLOB '*.rs' AND (s.last_line<t.first_line OR s.first_line>t.last_line)))
             )
             SELECT path,digest,first_line,last_line,name,line,confidence,start,end
             FROM matches WHERE occurrence=1 ORDER BY indirect,line,col,id LIMIT 32",
        )?;
        let source = &self.files[seed.file];
        let mut rows = edges.query(params![id, self.project, source.path, source.hash, names])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(4)?;
            let path: String = row.get(0)?;
            if super::super::category(&path) != "code" {
                continue;
            }
            let line = row.get::<_, u32>(5)? as usize;
            if line == 0 || line > self.files[seed.file].lines.len() {
                continue;
            }
            let hash: String = row.get(1)?;
            let first = row.get::<_, u32>(2)? as usize;
            let last = row.get::<_, u32>(3)? as usize;
            let start = row.get::<_, u32>(7)? as usize;
            let end = row.get::<_, u32>(8)? as usize;
            let Some(file) = self.file(allowed, &path, Some(&hash))? else {
                continue;
            };
            // Rust impl methods and their struct have separate spans.
            let lines = self.files[file].lines.len();
            if start == 0
                || start > end
                || end > lines
                || first == 0
                || first > last
                || last > lines
            {
                continue;
            }
            let target = Seed {
                file,
                start,
                end,
                symbol: name.clone(),
                origin: Origin::Graph,
                role: Role::Definition,
                confidence: row.get::<_, f32>(6)?.clamp(0., 1.),
                score: 202.,
            };
            let call = Seed {
                file: seed.file,
                role: Role::Call,
                start: line,
                end: line,
                symbol: name,
                ..target
            };
            let before = self.items.len();
            self.offer(&call, line, line, target.score);
            let after_call = self.items.len();
            self.offer(&target, start, start, target.score);
            self.offer(&target, first, last.min(first + 14), target.score);
            if end - start < 192
                && self.files[file].lines[start - 1..end]
                    .iter()
                    .map(String::len)
                    .sum::<usize>()
                    <= 8192
            {
                // Short blocks let tight task pages retain useful source
                // without having to fit a whole class at once.
                for (i, line) in (start..=end).step_by(24).enumerate() {
                    self.offer(&target, line, (line + 23).min(end), 194. - i as f32 * 2.);
                }
            }
            if self.items.len() == after_call {
                // No deliverable definition (e.g. oversized lines).
                self.items.truncate(before);
                continue;
            }
            return Ok(Some((path, first)));
        }
        Ok(None)
    }
}

// Parse only the selected symbol. Track simple assignments and enclosing
// guards. This is a local approximation, not control-flow analysis.
fn slice(issue: &Issue, lines: &[String], path: &Path, symbol: &str) -> Vec<(usize, usize)> {
    let mut parser = tree_sitter::Parser::new();
    let Some(language) = crate::parse::grammar(path) else {
        return vec![];
    };
    if parser.set_language(&language).is_err() {
        return vec![];
    }
    let source = lines.join("\n");
    let Some(tree) = parser.parse(source.as_bytes(), None) else {
        return vec![];
    };
    let mut work = vec![tree.root_node()];
    let mut excluded = vec![false; lines.len()];
    let mut statements = Vec::new();
    let mut definitions = Vec::new();
    let mut reads = vec![Vec::new(); lines.len()];
    let mut targets = HashSet::new();
    while let Some(node) = work.pop() {
        let a = node.start_position().row;
        let b = node.end_position().row;
        if b >= lines.len() {
            continue;
        }
        match node.kind() {
            "function_definition"
            | "function_item"
            | "function_declaration"
            | "method_definition"
            | "method_declaration"
                if a > 0 =>
            {
                excluded[a..=b].fill(true);
                continue;
            }
            "comment" | "string_literal" | "line_comment" | "block_comment" => continue,
            "string" => {
                // Python f-strings can read locals inside expressions.
                let mut cursor = node.walk();
                work.extend(
                    node.named_children(&mut cursor)
                        .filter(|n| n.kind() == "interpolation"),
                );
                continue;
            }
            // A registered callback can itself be the indexed symbol.
            // Other callbacks may start on the same registration line.
            "function_expression"
                if a == 0
                    && node
                        .child_by_field_name("name")
                        .and_then(|name| name.utf8_text(source.as_bytes()).ok())
                        == Some(symbol) =>
            {
                if let Some(body) = node.child_by_field_name("body") {
                    work.push(body);
                }
                continue;
            }
            "lambda" | "closure_expression" | "arrow_function" | "function_expression" => {
                excluded[a..=b].fill(true);
                continue;
            }
            // Script symbols include the outer declaration or assignment.
            // Visit its body directly so nested callbacks stay excluded.
            "variable_declarator" | "assignment_expression"
                if node
                    .child_by_field_name("value")
                    .or_else(|| node.child_by_field_name("right"))
                    .is_some_and(|rhs| {
                        matches!(rhs.kind(), "arrow_function" | "function_expression")
                    }) =>
            {
                if a == 0
                    && node
                        .parent()
                        .and_then(|p| p.parent())
                        .is_some_and(|p| matches!(p.kind(), "program" | "export_statement"))
                    && let Some(body) = node
                        .child_by_field_name("value")
                        .or_else(|| node.child_by_field_name("right"))
                        .and_then(|rhs| rhs.child_by_field_name("body"))
                {
                    work.push(body);
                } else {
                    excluded[a..=b].fill(true);
                }
                continue;
            }
            "if_statement" | "if_expression" | "elif_clause" | "while_statement"
            | "while_expression" => {
                let end = node
                    .child_by_field_name("condition")
                    .map_or(a, |c| c.end_position().row);
                if end - a < 10 {
                    statements.push((a, end, 3, node));
                }
            }
            "return_statement"
            | "return_expression"
            | "yield"
            | "raise_statement"
            | "throw_statement"
            | "assignment"
            | "assignment_expression"
            | "let_declaration"
            | "variable_declarator"
            | "call"
            | "call_expression" => {
                if let Some(left) = node
                    .child_by_field_name("left")
                    .or_else(|| node.child_by_field_name("pattern"))
                    .or_else(|| node.child_by_field_name("name"))
                {
                    let mut bind = |target: tree_sitter::Node<'_>| {
                        if target.kind() == "identifier"
                            && let Ok(id) = target.utf8_text(source.as_bytes())
                            && id != "_"
                        {
                            targets.insert(target.start_byte());
                            let block = std::iter::successors(node.parent(), |n| n.parent())
                                .find(|n| {
                                    matches!(
                                        n.kind(),
                                        "block" | "statement_block" | "compound_statement"
                                    )
                                })
                                .unwrap_or(tree.root_node());
                            definitions.push((id, a, b, block.byte_range()));
                        }
                    };
                    if matches!(
                        left.kind(),
                        "pattern_list" | "tuple_pattern" | "list_pattern" | "array_pattern"
                    ) {
                        let mut cursor = left.walk();
                        for target in left.named_children(&mut cursor).take(16) {
                            bind(target);
                        }
                    } else {
                        bind(left);
                    }
                }
                if b - a < 10 {
                    let bonus = match node.kind() {
                        "raise_statement" | "throw_statement" => 4,
                        "return_statement" | "return_expression" | "yield" => 3,
                        "call" | "call_expression" => 0,
                        _ => 1,
                    };
                    statements.push((a, b, bonus, node));
                }
            }
            // Rust shorthand initializers contain ordinary identifiers.
            // JS and TS use a dedicated node for the same local read.
            "identifier" | "shorthand_property_identifier"
                if !targets.contains(&node.start_byte()) =>
            {
                // A field or keyword label is not a read of a local binding.
                let label = node.parent().is_some_and(|parent| {
                    parent.child_by_field_name("attribute") == Some(node)
                        || parent.child_by_field_name("property") == Some(node)
                        || (parent.kind() == "keyword_argument"
                            && parent.child_by_field_name("name") == Some(node))
                });
                if !label
                    && reads[a].len() < 32
                    && let Ok(name) = node.utf8_text(source.as_bytes())
                {
                    reads[a].push(name);
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        work.extend(node.named_children(&mut cursor));
    }
    // A short parent statement can span a skipped callback. Do not
    // reintroduce it through scoring, assignment tracing or padding.
    let visible = |a: usize, b: usize| !excluded[a..=b].contains(&true);
    definitions.retain(|&(_, a, b, _)| visible(a, b));
    definitions.sort_by_key(|&(_, a, b, _)| (a, b));
    statements.retain(|&(a, b, _, _)| visible(a, b));
    let relevance: Vec<_> = lines.iter().map(|line| issue.relevance(line)).collect();
    let mut ranked = statements
        .into_iter()
        .map(|(a, b, bonus, node)| {
            let weight = relevance[a..=b].iter().copied().max().unwrap_or_default();
            (weight * 3 + bonus, a, b, node)
        })
        .collect::<Vec<_>>();
    ranked.sort_by_key(|&(value, a, _, _)| (std::cmp::Reverse(value), a));
    let mut anchors = HashSet::new();
    let mut selected = BTreeSet::new();
    for (_, a, b, node) in ranked.into_iter().filter(|s| anchors.insert(s.1)).take(5) {
        if selected.len() >= 14 {
            break;
        }
        selected.insert((a, b));
        let mut parent = node.parent();
        while let Some(p) = parent {
            if let Some(guard) = p.child_by_field_name("condition") {
                let start = p.start_position().row;
                let end = guard.end_position().row;
                if selected.len() < 14
                    && end <= a
                    && end >= start
                    && end - start < 8
                    && visible(start, end)
                {
                    selected.insert((start, end));
                }
            }
            parent = p.parent();
        }
    }
    // Walk both directions from relevant statements only. Avoid treating
    // every low-scoring fallback assignment as the start of a new flow.
    let mut queue: VecDeque<_> = selected.iter().copied().map(|span| (span, 0)).collect();
    let mut traced = HashSet::new();
    while let Some(((a, b), depth)) = queue.pop_front() {
        if selected.len() >= 14 {
            break;
        }
        // Follow a local value to its guards, consumers and derived bindings.
        // Only a write in the same or an enclosing block kills the value.
        // A sibling branch can assign its own alternative independently.
        if depth < 3 && (depth > 0 || relevance[a..=b].iter().any(|&v| v > 0)) {
            for &(name, first, last, ref block) in &definitions {
                if first < a || last > b || !traced.insert((name, first)) {
                    continue;
                }
                let stop = definitions
                    .iter()
                    .find(|&&(id, start, _, ref scope)| {
                        id == name && start > last && scope.contains(&block.start)
                    })
                    .map_or(lines.len() - 1, |d| d.1);
                for (line, _) in reads
                    .iter()
                    .enumerate()
                    .take(stop + 1)
                    .skip(last + 1)
                    .filter(|(_, names)| names.contains(&name))
                    .take(4)
                {
                    if selected.len() >= 14 {
                        break;
                    }
                    if excluded[line] {
                        continue;
                    }
                    let span = definitions
                        .iter()
                        .find(|&&(_, start, end, _)| {
                            start <= line && line <= end && end - start < 10
                        })
                        .map_or((line, line), |d| (d.1, d.2));
                    // A fallback anchor can become relevant when a value flows
                    // into it. Revisit it once even if already in the page.
                    if selected.insert(span) || !relevance[span.0..=span.1].iter().any(|&v| v > 0) {
                        queue.push_back((span, depth + 1));
                    }
                }
            }
        }
        if selected.len() >= 14 {
            break;
        }
        for &name in reads[a..=b].iter().flatten().take(32) {
            if let Some(&(_, first, last, _)) = definitions
                .iter()
                .rev()
                .find(|&&(id, _, end, _)| id == name && end < a)
                && last - first < 10
                && selected.insert((first, last))
            {
                queue.push_back(((first, last), depth + 1));
                if selected.len() >= 14 {
                    break;
                }
            }
        }
    }
    selected
        .into_iter()
        .map(|(a, b)| {
            let first = if a > 0 && !excluded[a - 1] { a - 1 } else { a };
            let extra = excluded[b + 1..]
                .iter()
                .take(2)
                .take_while(|&&skip| !skip)
                .count();
            (first, b + extra)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_lookups_do_not_expand_repair_candidates() {
        assert!(Issue::new("where is foo() defined?").is_none());
        assert!(Issue::new("修复登录时的报错").is_some());
        let q = Issue::new("Fix stale PriceLimit when reading quota").unwrap();
        assert!(q.score("_is_price_limit", "_is_price_limit") > q.score("check", "check"));
    }

    #[test]
    fn heading_parts_do_not_count_as_exact_method_names() {
        let issue = Issue::new("Fix Formatter.write_usage output").unwrap();
        assert!(issue.score("write_usage", "Formatter.write_usage") >= 12);
        assert!(issue.score("write", "Stream.write") < 6);
    }

    #[test]
    fn operators_are_matched_as_literals() {
        let q = Issue::new("fix x !== y in comparisons").unwrap();
        assert!(q.relevance("if left !== right") > q.relevance("if left == right"));
        let eq = Issue::new("bug: compare with ==").unwrap();
        assert!(!eq.has_operator("return left === right"));
        assert!(
            Issue::new("fix --offline flag")
                .unwrap()
                .operators
                .is_empty()
        );
    }

    #[test]
    fn diagnostic_requires_exact_annotation_and_tracks_its_import() {
        let mut plan = Plan {
            head: None,
            id: String::new(),
            project: ".".into(),
            files: vec![File {
                path: "app.py".into(),
                hash: "test".into(),
                lines: [
                    "from typing import Mapping",
                    "# value: Mapping[str, float]",
                    "other: Mapping[str, int]",
                    "",
                    "cost: Mapping[str, float]",
                ]
                .map(str::to_owned)
                .to_vec(),
            }],
            items: vec![],
            limit: 1,
            semantic: false,
            offline: false,
        };
        plan.diagnostic_types("expected Mapping[str, float]");
        // Check candidates before ranking bridges nearby lines.
        assert_eq!(
            plan.items
                .iter()
                .map(|e| (e.start, e.end))
                .collect::<Vec<_>>(),
            [(4, 5), (1, 1)]
        );
    }

    #[test]
    fn traces_a_guarded_failure_but_ignores_unrelated_field_and_keyword_labels() {
        let issue = Issue::new("fix decode_input failure").unwrap();
        let gap = "    audit()\n".repeat(8);
        let src = format!(
            "def run(raw):\n    parsed = decode_input(raw)\n{gap}    record(obj.parsed, parsed=False)\n{gap}    if not parsed:\n        raise Invalid()\n"
        );
        let lines = src.lines().map(str::to_owned).collect::<Vec<_>>();
        let ranges = slice(&issue, &lines, Path::new("pipeline.py"), "run");
        let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
        assert!(!has(10) && has(19) && has(20), "{ranges:?}");
    }

    #[test]
    fn follows_destructured_values_through_branches_and_stops_at_reassignment() {
        let issue = Issue::new("fix parse_address result").unwrap();
        let gap = "    audit()\n".repeat(8);
        let src = format!(
            "def bind(raw):\n    host, _, service = parse_address(raw)\n{gap}    if service:\n        port = int(service)\n    else:\n        port = 80\n{gap}    connect(port)\n{gap}    service = reset()\n{gap}    unrelated(service)\n"
        );
        let lines = src.lines().map(str::to_owned).collect::<Vec<_>>();
        let ranges = slice(&issue, &lines, Path::new("server.py"), "bind");
        let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
        for (i, line) in lines.iter().enumerate() {
            match line.trim() {
                "host, _, service = parse_address(raw)"
                | "if service:"
                | "port = int(service)"
                | "connect(port)" => assert!(has(i), "{line}: {ranges:?}"),
                "unrelated(service)" => assert!(!has(i), "{ranges:?}"),
                _ => {}
            }
        }
    }

    #[test]
    fn traces_prior_definitions_and_guards_across_distant_lines() {
        let issue = Issue::new("fix invoice_total calculation").unwrap();
        let mut lines = vec![
            "def bill(order):".to_owned(),
            "    amount = order.price".to_owned(),
        ];
        lines.extend((0..10).map(|_| "    audit()".to_owned()));
        lines.push("    adjusted = amount".into());
        lines.extend((0..8).map(|_| "    audit()".to_owned()));
        lines.push("    if order.ready:".into());
        lines.extend((0..10).map(|_| "        audit()".to_owned()));
        lines.push("        return invoice_total(adjusted)".into());
        let ranges = slice(&issue, &lines, Path::new("billing.py"), "bill");
        let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
        assert!(has(1) && has(12) && has(21) && has(32), "{ranges:?}");
        assert!(!has(16));
    }

    #[test]
    fn script_declarators_include_the_outer_arrow_but_skip_nested_callbacks() {
        let issue = Issue::new("fix emit_receipt failure").unwrap();
        for (path, declaration) in [
            ("bill.ts", "export const bill ="),
            ("bill.js", "module.exports.bill ="),
        ] {
            let mut lines = vec![
                declaration.to_owned(),
                "    (order) => {".into(),
                "    const cost = price(order);".into(),
            ];
            lines.extend((0..32).map(|_| "    tick();".to_owned()));
            lines.push("    const callback = () => { emit_receipt(0); };".into());
            lines.extend((0..32).map(|_| "    tick();".to_owned()));
            lines.push("    if (ready()) return emit_receipt(cost);".into());
            lines.push("};".into());
            let ranges = slice(&issue, &lines, Path::new(path), "bill");
            let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
            assert!(has(2) && has(68), "{path}: {ranges:?}");
            assert!(!has(35), "{path}: {ranges:?}");
        }
    }

    #[test]
    fn registered_callback_excludes_siblings_and_inline_callback_statements() {
        let issue = Issue::new("fix emit_receipt failure").unwrap();
        let mut lines = vec![
            "app.get('/', function other() { emit_receipt(0); }, function bill(order) {".into(),
            "    const cost = price(order);".into(),
        ];
        lines.extend((0..32).map(|_| "    tick();".to_owned()));
        lines.extend(
            [
                "    const log = audit(() => {",
                "        emit_receipt(0);",
                "    });",
                "    if (ready()) return emit_receipt(cost);",
                "});",
            ]
            .map(str::to_owned),
        );
        let ranges = slice(&issue, &lines, Path::new("route.js"), "bill");
        let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
        assert!(has(1) && has(37), "{ranges:?}");
        assert!(!has(0) && !has(35) && !has(36), "{ranges:?}");
    }

    #[test]
    fn shorthand_reads_local_values_but_explicit_field_names_do_not() {
        let issue = Issue::new("fix emit_receipt failure").unwrap();
        for (path, signature, record) in [
            ("bill.rs", "fn bill() {", "Receipt"),
            ("bill.js", "function bill() {", ""),
            ("bill.ts", "function bill() {", ""),
        ] {
            for (fields, reads_cost) in [("cost", true), ("cost: 0", false)] {
                let mut lines = vec![signature.to_owned()];
                lines.extend((0..10).map(|i| format!("    let other{i} = 0;")));
                lines.push("    let cost = price();".into());
                lines.extend((0..10).map(|_| "    tick();".to_owned()));
                lines.push(format!("    return emit_receipt({record}{{ {fields} }});"));
                lines.push("}".into());
                let ranges = slice(&issue, &lines, Path::new(path), "bill");
                let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
                assert!(has(22));
                assert_eq!(has(11), reads_cost, "{path} {fields} {ranges:?}");
            }
        }
    }

    #[test]
    fn traces_interpolated_variables_but_not_plain_string_contents() {
        let issue = Issue::new("fix emit_receipt failure").unwrap();
        for (value, reads_cost) in [(r#"f"total: {cost}""#, true), (r#""total: {cost}""#, false)] {
            let gap = "    audit()\n".repeat(10);
            let src = format!(
                "def bill():\n{}    cost = price()\n{gap}    return emit_receipt({value})",
                "    other = 0\n".repeat(10)
            );
            let lines = src.lines().map(str::to_owned).collect::<Vec<_>>();
            let ranges = slice(&issue, &lines, Path::new("bill.py"), "bill");
            let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
            assert!(has(22));
            assert_eq!(has(11), reads_cost, "{value} {ranges:?}");
        }
    }

    #[test]
    fn rust_nested_function_is_not_a_slice_anchor() {
        let issue = Issue::new("fix emit_receipt failure").unwrap();
        let mut lines = vec!["fn bill() {".to_owned(), "    let cost = price();".into()];
        lines.extend((0..14).map(|_| "    tick();".to_owned()));
        lines.push("    fn nested() { emit_receipt(0); }".into());
        lines.extend((0..8).map(|_| "    tick();".to_owned()));
        lines.push("    if ready() { emit_receipt(cost); }".into());
        lines.push("}".into());
        let ranges = slice(&issue, &lines, Path::new("billing.rs"), "bill");
        let has = |i| ranges.iter().any(|&(a, b)| a <= i && i <= b);
        assert!(has(1) && has(25), "{ranges:?}");
        assert!(!has(16), "{ranges:?}");
    }
}
