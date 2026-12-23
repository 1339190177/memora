//! Bounded candidate expansion. Co-edits, file reachability and naming
//! conventions are ranking signals, never proof of a symbol reference.
use super::*;
use std::cmp::Reverse;

#[derive(Default, Debug)]
struct Evidence {
    changes: usize,
    weight: usize,
    direct: usize,
    indirect: usize,
    role: Option<&'static str>,
    hash: Option<String>,
    definition: Option<usize>,
}
type Paths = HashMap<String, Evidence>;

fn history(index: &CodeIndex<'_>, seeds: &[&str], out: &mut Paths) {
    for commit in crate::git::prior_changes(Path::new(index.project)).unwrap_or_default() {
        let count = seeds
            .iter()
            .filter(|s| commit.iter().any(|p| p == *s))
            .count();
        if count == 0 {
            continue;
        }
        let weight = 1 + 12 / commit.len() + 3 * (count - 1);
        for path in commit {
            let e = out.entry(path).or_default();
            e.changes += 1;
            e.weight += weight;
        }
    }
}

// Traverse imports, calls and type relations in one direction at a time.
// Bound fanout before aggregation, including for high-degree utilities.
fn neighbors(
    index: &CodeIndex<'_>,
    path: &str,
    incoming: bool,
) -> Result<Vec<(String, String, usize)>> {
    let (import_from, import_to, call_from, call_to, rel_from, rel_to) = if incoming {
        ("target", "file", "target", "caller", "target", "src")
    } else {
        ("file", "target", "caller", "target", "src", "target")
    };
    let sql = format!(
"WITH seed AS (SELECT id FROM code_file WHERE project=?1 AND path=?2),
        symbols AS (SELECT id FROM code_symbol WHERE file=(SELECT id FROM seed)),
        edges(id) AS (
            SELECT * FROM (SELECT i.{import_to} FROM code_import i WHERE i.{import_from}=(SELECT id FROM seed) AND i.target IS NOT NULL LIMIT 128)
            UNION ALL SELECT * FROM (SELECT t.file FROM code_call k JOIN code_symbol t ON t.id=k.{call_to}
                WHERE k.{call_from} IN symbols AND k.target IS NOT NULL AND k.forwarded IS NULL AND k.declared IS NULL LIMIT 256)
            UNION ALL SELECT * FROM (SELECT t.file FROM code_rel r JOIN code_symbol t ON t.id=r.{rel_to}
                WHERE r.{rel_from} IN symbols AND r.target IS NOT NULL LIMIT 128))
        SELECT f.path, f.digest, count(*) FROM edges JOIN code_file f ON f.id=edges.id
        WHERE f.project=?1 AND f.path!=?2 GROUP BY f.id ORDER BY 3 DESC,1 LIMIT 32");
    let mut stmt = index.db.prepare_cached(&sql)?;
    Ok(stmt
        .query_map(params![index.project, path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn walk(
    index: &CodeIndex<'_>,
    seeds: &[&str],
    allowed: &HashSet<String>,
    incoming: bool,
    out: &mut Paths,
) -> Result<()> {
    let mut frontier = HashMap::<String, usize>::new();
    for seed in seeds {
        for (path, hash, count) in neighbors(index, seed, incoming)? {
            if seeds.contains(&path.as_str()) || !allowed.contains(&path) {
                continue;
            }
            let weight = 4 + count.min(5);
            *frontier.entry(path.clone()).or_default() += weight;
            let e = out.entry(path).or_default();
            e.hash = Some(hash);
            e.direct += weight;
        }
    }
    let mut next: Vec<_> = frontier.into_iter().map(|(p, w)| (Reverse(w), p)).collect();
    next.sort_unstable();
    for (_, mid) in next.into_iter().take(8) {
        if read(Path::new(index.project), &mid)?
            .is_none_or(|s| !admissible(&mid, &s) || Some(digest(&s)) != out[&mid].hash)
        {
            continue;
        }
        for (path, hash, _) in neighbors(index, &mid, incoming)? {
            if seeds.contains(&path.as_str()) || !allowed.contains(&path) {
                continue;
            }
            let e = out.entry(path).or_default();
            e.hash = Some(hash);
            e.indirect += 1;
        }
    }
    Ok(())
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let base = name.split('.').next().unwrap_or_default();
    let base = base.strip_prefix("test_").unwrap_or(base);
    base.strip_suffix("_test")
        .or_else(|| base.strip_suffix("Test"))
        .unwrap_or(base)
}

fn role(path: &str) -> &'static str {
    if path.starts_with(".github/") {
        "automation"
    } else if test_file(path) || path.ends_with("Test.java") {
        "test"
    } else if path.ends_with(".d.ts") || path.ends_with(".pyi") || path.ends_with(".h") {
        "declaration"
    } else if text_path(Path::new(path))
        || matches!(stem(path), "config" | "settings" | "configuration")
    {
        "config"
    } else if tree::text_file(Path::new(path)) {
        "document"
    } else {
        "implementation"
    }
}

// A call site alone does not fill an implementation slot. Only use a
// named operation when it has one unambiguous definition in this project.
fn definitions(
    index: &CodeIndex<'_>,
    q: &str,
    allowed: &HashSet<String>,
    out: &mut Paths,
) -> Result<()> {
    let mut stmt = index.db.prepare_cached(
        "SELECT f.path,f.digest,s.first_line FROM code_symbol s JOIN code_file f ON s.file=f.id
         WHERE f.project=?1 AND s.name=?2 AND s.kind='function' AND s.is_test=0 LIMIT 2",
    )?;
    let mut seen = HashSet::new();
    for (n, _) in q.match_indices('(').take(12) {
        let name = q[..n]
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        if !(5..=80).contains(&name.len()) || !seen.insert(name) {
            continue;
        }
        let mut rows = stmt.query(params![index.project, name])?;
        let Some(row) = rows.next()? else { continue };
        let path: String = row.get(0)?;
        let hash: String = row.get(1)?;
        let line = row.get::<_, i64>(2)? as usize;
        if rows.next()?.is_none() && allowed.contains(&path) && !test_file(&path) {
            let e = out.entry(path).or_default();
            e.role = Some("implementation");
            e.hash = Some(hash);
            e.definition.get_or_insert(line);
        }
    }
    Ok(())
}

fn roles(q: &str, seeds: &[&str], allowed: &HashSet<String>, out: &mut Paths) {
    let lower = q.to_ascii_lowercase();
    let expanded = crate::dictionary::translate(q, false).prompt(q);
    let terms = crate::search::terms(&expanded);
    let query_terms: HashSet<_> = terms.split_whitespace().collect();
    let named = lower
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-' | '_' | '/'))
        .map(|s| s.trim_end_matches('.').trim_start_matches("./"))
        .filter(|s| s.contains('.'))
        .collect::<HashSet<_>>();
    let mut wanted = vec!["implementation", "declaration", "config"];
    if wants_tests(q) {
        wanted.push("test")
    }
    wanted.retain(|r| !seeds.iter().any(|s| role(s) == *r));
    if wanted.is_empty() {
        return;
    }
    let modules: Vec<_> = seeds
        .iter()
        .map(|p| stem(p))
        .filter(|s| s.len() >= 4 && !matches!(*s, "index" | "main" | "__init__" | "tests"))
        .collect();
    for path in allowed {
        let name = stem(path);
        let explicit = !named.is_empty() && named.contains(path.to_ascii_lowercase().as_str());
        let kind = role(path);
        // Require evidence for the actual candidate name. A request for
        // settings alone cannot justify every configuration file in a tree.
        let related = if kind == "config" {
            let key = name.to_ascii_lowercase();
            query_terms.contains(key.as_str())
                || (!text_path(Path::new(path))
                    && !key.is_empty()
                    && query_terms.iter().any(|term| term.starts_with(&key)))
        } else {
            modules.contains(&name)
        };
        if wanted.contains(&kind) && (explicit || related) {
            out.entry(path.clone()).or_default().role = Some(kind);
        }
    }
}

pub(in crate::navigation) fn expand(
    index: &CodeIndex<'_>,
    q: &str,
    allowed: &HashSet<String>,
    pool: &mut Vec<Candidate>,
    limit: usize,
) -> Result<()> {
    let Ok(mode) = std::env::var("MEMORA_NAV_SOURCES") else {
        return Ok(());
    };
    let enabled = |name| mode == "all" || mode.split(',').any(|m| m == name);
    if limit < 5 || !["graph", "history", "roles"].into_iter().any(enabled) {
        return Ok(());
    }
    let root = Path::new(index.project);
    // Rejected files do not occupy a result slot or count as a filled role.
    let mut seeds = vec![];
    let mut slot = pool.len();
    for (position, c) in pool.iter().take(8).enumerate() {
        if allowed.contains(&c.path)
            && let Some(s) = read(root, &c.path)?
            && admissible(&c.path, &s)
            && Some(digest(&s)) == c.hash
        {
            seeds.push(c.path.as_str());
            if seeds.len() == 5 {
                slot = position;
                break;
            }
        }
    }
    if seeds.is_empty() {
        return Ok(());
    }
    let mut out = Paths::new();
    if enabled("history") {
        history(index, &seeds, &mut out)
    }
    if enabled("graph") {
        walk(index, &seeds, allowed, false, &mut out)?;
        walk(index, &seeds, allowed, true, &mut out)?;
    }
    if enabled("roles") {
        roles(q, &seeds, allowed, &mut out);
        // Ignore incidental calls in pasted traces and reproduction code.
        definitions(
            index,
            q.lines().next().unwrap_or_default(),
            allowed,
            &mut out,
        )?;
    }
    let terms = words(q);
    // Keep the fifth result if it belongs to the same implementation
    // family as a higher-ranked file (e.g. sibling parsers).
    let promote = pool.get(slot).is_none_or(|last| {
        let p = Path::new(&last.path);
        let paired = pool.iter().take(slot).any(|c| {
            Path::new(&c.path).parent() == p.parent()
                && !test_file(&c.path)
                && stem(&last.path)
                    .chars()
                    .rev()
                    .zip(stem(&c.path).chars().rev())
                    .take_while(|(a, b)| a == b)
                    .count()
                    >= 6
        });
        !paired
            && (matches!(last.via.as_str(), "search" | "tracked_text")
                || last.via.starts_with("IMPORT from "))
    });

    let unique_history = out
        .iter()
        .filter(|(p, e)| e.changes > 0 && !seeds.contains(&p.as_str()) && allowed.contains(*p))
        .count()
        == 1;

    // Reproduction snippets and stack traces frequently mention tests,
    // even when the requested fix belongs in production code.
    let test_focus = wants_tests(q.lines().next().unwrap_or_default());
    let mut ranked = vec![];
    for (path, e) in out {
        if !allowed.contains(&path)
            || seeds.contains(&path.as_str())
            || path.len() > 512
            || memora_storage::sensitive(&path)
        {
            continue;
        }
        let matched = terms.contains(&stem(&path).to_ascii_lowercase())
            || seeds
                .iter()
                .any(|s| stem(s).len() >= 4 && stem(s) == stem(&path) && stem(s) != "index");
        // Weight independent signals but cap the contribution of frequently
        // modified files. Reserve one top-five slot for a strong candidate.
        let mut score = e.direct
            + 2 * e.indirect
            + (e.weight * 2 + 4 * e.changes).min(24)
            + usize::from(matched) * 16;
        if unique_history && e.changes > 0 {
            score += 36
        }
        if e.role.is_some() {
            score += if e.definition.is_some() {
                100
            } else if e.role == Some("config") {
                72
            } else {
                22
            }
        }
        if role(&path) == "test" && !test_focus {
            score /= 3
        }
        let via = if let Some(kind) = e.role {
            format!("missing_{kind}")
        } else if e.changes > 0 {
            "cochange".into()
        } else if e.indirect > 0 {
            "graph_2hop".into()
        } else {
            "graph_1hop".into()
        };
        ranked.push((Reverse(score), path, via, e.hash, e.definition));
    }
    ranked.sort_unstable();
    let mut inserted = 0;
    for (Reverse(score), path, via, hash, definition) in ranked.into_iter().take(8) {
        let Some(src) = read(root, &path)? else {
            continue;
        };
        if !admissible(&path, &src) || src.is_empty() {
            continue;
        }
        let actual = digest(&src);
        if hash.is_some_and(|v| v != actual) {
            continue;
        }
        let pos = pool.iter().position(|c| c.path == path);
        let pin = if inserted == 0 && score >= 17 && promote {
            slot
        } else {
            8 + inserted
        };
        if pin >= limit && pin != slot
            || (pos.is_none_or(|n| n >= limit)
                && pool
                    .get(limit - 1)
                    .is_some_and(|c| c.via == "identifier_passage"))
        {
            continue;
        }
        if pos.is_some_and(|n| n <= pin) {
            continue;
        }
        let item = if let Some(n) = pos {
            let mut existing = pool.remove(n);
            if let Some(line) = definition {
                existing.start = line;
                existing.end = line;
                existing.via = via;
            }
            existing
        } else {
            let mut best = (0, 1usize);
            for (i, line) in src.lines().take(2000).enumerate() {
                if line.len() > 2048 {
                    continue;
                }
                let n = words(line).intersection(&terms).count();
                if n > best.0 {
                    best = (n, i + 1)
                }
            }
            if let Some(line) = definition {
                best.1 = line;
            }
            Candidate {
                path,
                start: best.1.saturating_sub(2usize).max(1),
                end: (best.1 + 4).min(src.lines().count()),
                hash: Some(actual),
                via,
            }
        };
        pool.insert(pin.min(pool.len()), item);
        inserted += 1;
        if inserted == 3 {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
