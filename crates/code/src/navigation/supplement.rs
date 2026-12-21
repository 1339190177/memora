//! One bounded pass over resolved edges and tracked text. No recursive expansion.
use super::*;

pub(super) fn text_path(p: &Path) -> bool {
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

pub(super) fn assertion(line: &str) -> bool {
    let line = line.trim_start();
    ["expect(", "assert", "require.", "t.expect(", "should("]
        .iter()
        .any(|s| line.starts_with(s))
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
    let mut extra = vec![];
    if let Some(r) = r.filter(|r| !r.literal_only) {
        graph(index, r, &terms, &mut extra)?;
    }
    let lower = q.to_ascii_lowercase();
    let tests = wants_tests(q);
    let stems = pool
        .iter()
        .take(3)
        .filter_map(|c| Path::new(&c.path).file_stem()?.to_str())
        .map(|s| s.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let mut paths = allowed
        .iter()
        .filter(|p| {
            text_path(Path::new(p)) || tree::text_file(Path::new(p)) || (tests && test_file(p))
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
            let paired = stem.len() >= 5 && stems.contains(&stem) && terms.contains(&stem);
            let score = if tests
                && test_file(p)
                && file.split('.').next().is_some_and(|name| {
                    !matches!(name, "test" | "tests" | "spec" | "index") && terms.contains(name)
                }) {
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
        let test = tests && test_file(path);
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
        if !named && (best.0 == 0 || (path_score == 0 && terms.len() > 1)) {
            continue;
        }
        let score = if test && (named || path_score == 110) && best.0 > 0 {
            if explicit { 15 } else { 14 }
        } else if explicit {
            13
        } else if named {
            12
        } else if path_score == 100 {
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
                via: if test { "test_source" } else { "tracked_text" }.into(),
            },
        ));
    }
    extra.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.path.cmp(&b.1.path))
            .then(a.1.start.cmp(&b.1.start))
    });
    let mut reserved = false;
    for (score, c) in extra {
        let pos = pool.iter().position(|item| item.path == c.path);
        let pin = if score >= 14 || (score >= 12 && (q == c.path || pool.is_empty())) {
            0
        } else if score >= 12 {
            1.min(pool.len())
        } else {
            4.min(pool.len())
        };
        if !reserved && score >= 10 && (score >= 14 || pos.is_none_or(|n| n > pin)) {
            if let Some(n) = pos {
                pool.remove(n);
            }
            pool.insert(pin, c);
            reserved = true;
        } else if pos.is_none() {
            pool.push(c)
        }
    }
    Ok(())
}
