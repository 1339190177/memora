//! One bounded pass over resolved edges and tracked text. No recursive expansion.
mod clues;
mod routes;
use super::*;
pub(super) use routes::expand;

pub(crate) fn text_path(p: &Path) -> bool {
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    !name.starts_with('.')
        && !matches!(name, "package-lock.json" | "composer.lock" | "yarn.lock")
        && (name == "Makefile"
            || matches!(
                p.extension().and_then(|s| s.to_str()),
                Some("json" | "html" | "yml" | "yaml" | "xml" | "rst")
            ))
}

pub(super) fn safe_text(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    ![
        "password",
        "secret",
        "access_token",
        "api_key",
        "apikey",
        "private_key",
        "authorization",
        "credentials",
        "bearer ",
        "client_key",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

pub(super) fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 4 && s.len() <= 96)
        .map(str::to_ascii_lowercase)
        .filter(|s| {
            !matches!(
                s.as_str(),
                "this"
                    | "that"
                    | "with"
                    | "from"
                    | "have"
                    | "when"
                    | "should"
                    | "would"
                    | "where"
                    | "which"
                    | "file"
                    | "files"
                    | "code"
                    | "return"
                    | "function"
                    | "implementation"
                    | "true"
                    | "false"
                    | "https"
                    | "http"
                    | "github"
                    | "import"
                    | "const"
                    | "class"
                    | "self"
                    | "name"
                    | "string"
                    | "value"
                    | "error"
                    | "null"
                    | "default"
            )
        })
        .take(48)
        .collect()
}

// A referenced sibling type can be outside the lexical shortlist. Require both
// parts of its name in the question, a same-directory definition, and a
// resolved relation from this file. Do not guess a path from a suffix alone.
fn sibling(
    index: &CodeIndex<'_>,
    path: &str,
    hash: &str,
    terms: &HashSet<String>,
    out: &mut Vec<(usize, Candidate)>,
) -> Result<()> {
    let seed = Path::new(path);
    let Some(stem) = seed.file_stem().and_then(|s| s.to_str()) else {
        return Ok(());
    };
    if stem.len() < 4 || !terms.contains(&stem.to_ascii_lowercase()) {
        return Ok(());
    }
    let mut stmt = index.db.prepare_cached(
        "SELECT f.path,f.digest,t.name,t.first_line,t.last_line
         FROM code_file base JOIN code_symbol s ON s.file=base.id
         JOIN code_rel r ON r.src=s.id JOIN code_symbol t ON t.id=r.target
         JOIN code_file f ON f.id=t.file
         WHERE base.project=?1 AND base.path=?2 AND base.digest=?3 AND f.project=?1
         AND f.id!=base.id AND t.name LIKE ?4 AND t.name!=?5
         ORDER BY t.id LIMIT 32",
    )?;
    let mut rows = stmt.query(params![index.project, path, hash, format!("{stem}%"), stem])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(2)?;
        let dest: String = row.get(0)?;
        let target = Path::new(&dest);
        if target.parent() != seed.parent()
            || target.file_stem() != Some(name.as_ref())
            || !name
                .strip_prefix(stem)
                .is_some_and(|s| terms.contains(&s.to_ascii_lowercase()))
        {
            continue;
        }
        let start = row.get::<_, i64>(3)? as usize;
        let end = row.get::<_, i64>(4)? as usize;
        out.push((
            11,
            Candidate {
                path: dest,
                start,
                end: end.min(start + 59),
                hash: Some(row.get(1)?),
                via: format!("related type from {path}"),
            },
        ));
        break;
    }
    Ok(())
}

fn graph(
    index: &CodeIndex<'_>,
    r: &Results,
    terms: &HashSet<String>,
    out: &mut Vec<(usize, Candidate)>,
) -> Result<()> {
    let mut stmt=index.db.prepare_cached(
      "WITH seed AS (
         SELECT s.id,s.file FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.first_line=?4 AND s.qualified=?5
       ), edges(id,kind) AS (
         SELECT rel.target,rel.kind FROM seed JOIN code_rel rel ON rel.src=seed.id WHERE rel.target IS NOT NULL
         UNION ALL SELECT c.target,'CALLS' FROM seed JOIN code_call c ON c.caller=seed.id WHERE c.target IS NOT NULL AND c.forwarded IS NULL AND c.declared IS NULL
         UNION ALL SELECT c.caller,'CALLER' FROM seed JOIN code_call c ON c.target=seed.id WHERE c.forwarded IS NULL AND c.declared IS NULL
         UNION ALL SELECT s.id,'IMPORT' FROM seed JOIN code_import i ON i.file=seed.file JOIN code_symbol s ON s.file=i.target AND s.name=i.original
       )
       SELECT f.path,f.digest,s.name,s.first_line,s.last_line,e.kind FROM edges e
       JOIN code_symbol s ON s.id=e.id JOIN code_file f ON f.id=s.file
       WHERE f.project=?1 AND f.path!=?2 ORDER BY s.id,e.kind LIMIT 64")?;
    let mut seeds = HashSet::new();
    for h in &r.hits {
        let loc = &h.location;
        if !seeds.insert(&loc.path) {
            continue;
        }
        if seeds.len() > 2 {
            break;
        }
        let Some(Some(hash)) = r.checked.get(&loc.path) else {
            continue;
        };
        if read(Path::new(index.project), &loc.path)?.is_none_or(|s| digest(&s) != *hash) {
            continue;
        }
        sibling(index, &loc.path, hash, terms, out)?;
        let mut rows = stmt.query(params![
            index.project,
            loc.path,
            hash,
            loc.start as i64,
            loc.name
        ])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let name: String = row.get(2)?;
            let kind: String = row.get(5)?;
            let lower = name.to_ascii_lowercase();
            let stem = Path::new(&path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let seed = loc
                .name
                .rsplit("::")
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let exact = terms.contains(&lower) || terms.contains(&stem);
            let related = seed.len() >= 5 && lower.starts_with(&seed) && lower != seed;
            let score = if exact {
                8
            } else if related {
                6
            } else if kind == "IMPORT" {
                continue;
            } else {
                1
            };
            let start = row.get::<_, i64>(3)? as usize;
            let end = row.get::<_, i64>(4)? as usize;
            out.push((
                score,
                Candidate {
                    path,
                    start,
                    end: end.min(start + 59),
                    hash: Some(row.get(1)?),
                    via: format!("{kind} from {}", loc.path),
                },
            ));
        }
    }
    Ok(())
}

// Anonymous test callbacks can have no indexed symbol. Only scan test
// files on explicit requests, under the same bounds as text supplements.
pub(crate) fn test_file(path: &str) -> bool {
    path.split('/')
        .any(|s| matches!(s, "test" | "tests" | "spec" | "specs" | "__tests__"))
        || path.contains(".test.")
        || path.contains(".spec.")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|file| file.starts_with("test_") || file.contains("_test."))
}

fn rust_assertion_name(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line
        .strip_prefix("std::")
        .or_else(|| line.strip_prefix("core::"))
        .unwrap_or(line);
    [
        "debug_assert_eq!",
        "debug_assert_ne!",
        "debug_assert!",
        "assert_eq!",
        "assert_ne!",
        "assert!",
    ]
    .into_iter()
    .find(|name| {
        line.strip_prefix(name)
            .is_some_and(|rest| rest.trim_start().starts_with(['(', '[', '{']))
    })
}

pub(super) fn assertion(line: &str) -> bool {
    let line = line.trim_start();
    ["expect(", "assert", "require.", "t.expect(", "should("]
        .iter()
        .any(|s| line.starts_with(s))
        || rust_assertion_name(line).is_some()
}

fn delimiter_delta(line: &str) -> i32 {
    let mut depth = 0;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' {
                chars.next();
                continue;
            }
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

// A later operand line still belongs to the assertion that opened above it.
pub(super) fn assertion_covers(lines: &[String], line: usize) -> bool {
    if line == 0 || line > lines.len() {
        return false;
    }
    if assertion(&lines[line - 1]) {
        return true;
    }
    let start = line.saturating_sub(16).max(1);
    for open in (start..line).rev() {
        if !assertion(&lines[open - 1]) {
            continue;
        }
        let mut depth = 0;
        for current in open..=line {
            depth += delimiter_delta(&lines[current - 1]);
            if current < line && depth <= 0 {
                break;
            }
            if current == line && depth > 0 {
                return true;
            }
        }
    }
    false
}

pub(super) fn wants_tests(q: &str) -> bool {
    q.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| {
            matches!(
                w,
                "test" | "tests" | "spec" | "specs" | "assertion" | "expect"
            )
        })
        || q.contains("测试")
        || q.contains("断言")
}

pub(super) fn extend(
    index: &CodeIndex<'_>,
    q: &str,
    r: Option<&Results>,
    allowed: &HashSet<String>,
    pool: &mut Vec<Candidate>,
    nav: &mut Navigation,
) -> Result<()> {
    let terms = words(q);
    let title = q.lines().next().unwrap_or(q);
    let title_terms = words(title);
    let issue = title_terms.iter().any(|s| {
        matches!(
            s.as_str(),
            "fixes" | "fails" | "crashes" | "incorrect" | "error" | "failure"
        )
    }) || title.to_ascii_lowercase().contains("bug")
        || title.to_ascii_lowercase().starts_with("fix")
        || q.contains("修复")
        || q.contains("报错");
    let mut extra = vec![];
    if let Some(r) = r.filter(|r| !r.literal_only) {
        graph(index, r, &terms, &mut extra)?;
        clues::identifiers(index, q, &mut extra)?;
    }
    let lower = q.to_ascii_lowercase();
    let tests = wants_tests(q);
    // A short bug report may name a failing test while asking for a fix.
    let focused_test =
        tests && !issue && q.lines().count() == 1 && q.split_whitespace().count() <= 8;
    let stems = pool
        .iter()
        .take(3)
        .filter_map(|c| Path::new(&c.path).file_stem()?.to_str())
        .map(|s| s.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    // Pair the leading module with its declaration and conventional tests.
    // Use the existing scan budget and byte/digest checks for every candidate.
    let modules: Vec<_> = pool
        .iter()
        .take(3)
        .filter_map(|c| {
            let p = Path::new(&c.path);
            let stem = p.file_stem()?.to_str()?;
            (stem.len() >= 4
                && !matches!(stem, "index" | "main" | "__init__")
                && !test_file(&c.path))
            .then_some((p, stem))
        })
        .collect();
    let mut partners = HashMap::new();
    for (p, stem) in &modules {
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(ext, "js" | "jsx" | "tsx" | "mjs") {
            partners.insert(p.with_extension("d.ts"), "type_declaration");
        }
        if (tests || issue) && title_terms.contains(&stem.to_ascii_lowercase()) {
            for name in [
                format!("test_{stem}.{ext}"),
                format!("{stem}_test.{ext}"),
                format!("{stem}.test.{ext}"),
                format!("{stem}.spec.{ext}"),
                format!("{stem}Test.{ext}"),
            ] {
                partners.insert(p.with_file_name(&name), "module_test");
                for dir in p.ancestors().skip(1).take(3) {
                    for sub in ["tests", "test", "__tests__"] {
                        partners.insert(dir.join(sub).join(&name), "module_test");
                    }
                }
            }
        }
    }
    // Issue titles often name an operation rather than its containing
    // module. Match conventional tests by the complete operation name.
    let operations: HashSet<_> = title_terms
        .iter()
        .filter(|term| term.len() >= 5 && title.contains(&format!("{term}(")))
        .map(|term| format!("test_{term}"))
        .collect();
    if !operations.is_empty() {
        for path in allowed.iter().filter(|p| test_file(p)) {
            if Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| operations.contains(s))
            {
                partners.insert(Path::new(path).to_owned(), "operation_test");
            }
        }
    }
    let component = title
        .trim_start()
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .map(|(s, _)| s)
        .filter(|s| s.len() >= 5 && s.chars().all(char::is_alphanumeric));
    if let Some(component) = component {
        let hook = format!("use{component}");
        for path in allowed.iter().filter(|p| p.contains(&hook)) {
            if Path::new(path).file_stem() == Some(hook.as_ref())
                && matches!(
                    Path::new(path).extension().and_then(|s| s.to_str()),
                    Some("js" | "jsx" | "ts" | "tsx")
                )
            {
                partners.insert(Path::new(path).to_owned(), "component_hook");
            }
        }
    }
    let members = clues::Members::new(index, q, pool)?;
    for path in allowed {
        let p = Path::new(path);
        if let Some(role) = members.role(p) {
            partners.entry(p.to_owned()).or_insert(role);
        }
    }
    let mut paths = allowed
        .iter()
        .filter(|p| {
            text_path(Path::new(p))
                || tree::text_file(Path::new(p))
                || (tests && test_file(p))
                || partners.contains_key(Path::new(p))
        })
        .map(|p| {
            let file = p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase();
            let direct = lower.contains(&file);
            let explicit = lower.contains(&p.to_ascii_lowercase());
            let stem = Path::new(p)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let paired = stem.len() >= 5
                && (stems.contains(&stem) && terms.contains(&stem)
                    || (tree::text_file(Path::new(p))
                        && modules.iter().any(|(_, module)| {
                            let name = module.to_ascii_lowercase();
                            name == stem.replace('-', "")
                                && (terms.contains(&name)
                                    || stem.split('-').all(|part| lower.contains(part)))
                        })));
            let score = if paired && tree::text_file(Path::new(p)) {
                125
            } else if partners.contains_key(Path::new(p)) {
                120
            } else if tests
                && test_file(p)
                && file.split('.').next().is_some_and(|name| {
                    !matches!(name, "test" | "tests" | "spec" | "index") && terms.contains(name)
                })
            {
                110
            } else if paired {
                100
            } else {
                words(p).intersection(&terms).count()
            };
            (std::cmp::Reverse((explicit, direct, score)), p)
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();
    // A doc linking the actual module disambiguates declarations with
    // the same filename in different packages.
    let mut linked_types = HashSet::new();
    let mut bytes = 0;
    for (std::cmp::Reverse((explicit, named, path_score)), path) in paths {
        if nav.scanned_text_files >= 32 || bytes >= 1024 * 1024 {
            nav.text_scan_limited = true;
            break;
        }
        if path.len() > 512 || memora_storage::sensitive(path) {
            continue;
        }
        let root = Path::new(index.project);
        let Ok(meta) = root.join(path).symlink_metadata() else {
            continue;
        };
        if meta.len() > 1024 * 1024 - bytes as u64 {
            nav.text_scan_limited = true;
            continue;
        }
        if meta.len() > 131072 || !meta.is_file() {
            continue;
        }
        nav.scanned_text_files += 1;
        let Some(src) = read(root, path)? else {
            continue;
        };
        bytes += src.len();
        if !admissible(path, &src) {
            continue;
        }
        let partner = partners.get(Path::new(path));
        if let Some(&role @ ("sibling_method" | "member_source")) = partner {
            if let Some((n, score)) = members.locate(role, Path::new(path), &src) {
                extra.push((
                    score,
                    Candidate {
                        path: path.clone(),
                        start: n.saturating_sub(2) + 1,
                        end: (n + 4).min(src.lines().count()),
                        hash: Some(digest(&src)),
                        via: role.into(),
                    },
                ));
            }
            continue;
        }
        let test = (tests || partner.is_some()) && test_file(path);
        let mut best = (0, 1);
        let mut previous = 0;
        for (n, line) in src.lines().enumerate() {
            if line.len() > 2048 {
                continue;
            }
            let matched = words(line).intersection(&terms).count();
            let line_score = if test && assertion(line) && (matched > 0 || previous > 0) {
                matched + previous + 2
            } else {
                matched
            };
            previous = if assertion(line) { 0 } else { matched };
            if line_score > best.0 {
                best = (line_score, n + 1)
            }
        }
        let linked_doc = tree::text_file(Path::new(path))
            && path_score == 125
            && modules.iter().any(|(p, _)| {
                if src.contains(p.to_string_lossy().as_ref()) {
                    linked_types.insert(p.with_extension("d.ts"));
                    true
                } else {
                    false
                }
            });
        if !linked_doc
            && !named
            && partner.is_none()
            && (best.0 == 0 || (path_score == 0 && terms.len() > 1))
        {
            continue;
        }
        let score = if test && focused_test && (named || path_score == 110) && best.0 > 0 {
            15
        } else if linked_doc {
            12
        } else if partner.is_some() {
            11
        } else if test && !explicit && !focused_test {
            5
        } else if explicit {
            13
        } else if named {
            12
        } else if matches!(path_score, 100 | 125) {
            10
        } else {
            (best.0 + path_score).min(5)
        };
        let line = best.1;
        extra.push((
            score,
            Candidate {
                path: path.clone(),
                start: line.saturating_sub(2).max(1),
                end: (line + 2).min(src.lines().count()),
                hash: Some(digest(&src)),
                via: partner
                    .copied()
                    .unwrap_or(if test { "test_source" } else { "tracked_text" })
                    .into(),
            },
        ));
    }
    for (score, candidate) in &mut extra {
        if candidate.via == "type_declaration" && linked_types.contains(Path::new(&candidate.path))
        {
            *score = 12;
        }
    }
    extra.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.path.cmp(&b.1.path))
            .then(a.1.start.cmp(&b.1.start))
    });
    // Preserve the primary search result and limit duplicate fixture
    // names in the first five for prose tasks.
    if pool.len() > 5 && q.split_whitespace().count() >= 4 {
        let mut names = HashSet::new();
        let mut pos = 0;
        for i in 0..pool.len() {
            let name = pool[i].path.rsplit('/').next().unwrap_or_default();
            if (test_file(&pool[i].path) || name.starts_with(|c: char| c.is_ascii_digit()))
                && !names.insert(name.to_owned())
            {
                continue;
            }
            pool[pos..=i].rotate_right(1);
            pos += 1;
            if pos == 5 {
                break;
            }
        }
    }
    let mut reserved = 0;
    let mut roles = HashSet::new();
    for (score, c) in extra {
        let pos = pool.iter().position(|item| item.path == c.path);
        let pin = if score == 15 || (score >= 12 && (q == c.path || pool.is_empty())) {
            0
        } else if score >= 12 {
            1.min(pool.len())
        } else {
            4.min(pool.len())
        };
        if reserved < 2
            && score >= 10
            && (pos.is_none_or(|n| n > pin) || (score == 15 && pos == Some(0)))
            && roles.insert(c.via.clone())
        {
            let item = if let Some(n) = pos {
                let original = pool.remove(n);
                if score == 15 { c } else { original }
            } else {
                c
            };
            pool.insert(pin, item);
            reserved += 1;
        } else if pos.is_none() {
            pool.push(c)
        }
    }
    Ok(())
}
