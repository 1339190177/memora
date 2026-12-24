//! Bounded, directed paths from search hits. A call can extend a route only
//! when both endpoint symbols still refer to the verified worktree.
use super::{candidates::Seed, *};

#[derive(Clone)]
struct Symbol {
    id: i64,
    file: usize,
    start: usize,
    end: usize,
    name: String,
}
#[derive(Clone)]
struct Route {
    nodes: Vec<Symbol>,
    sites: Vec<usize>,
    score: i32,
}

fn matches_query(name: &str, terms: &HashSet<String>) -> i32 {
    if terms.contains(&name.to_ascii_lowercase()) {
        return 2;
    }
    i32::from(
        crate::search::terms(name)
            .split_whitespace()
            .any(|s| terms.contains(s)),
    )
}

impl Plan {
    pub(super) fn routes(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        seeds: &[Seed],
        query: &str,
    ) -> Result<()> {
        let terms = supplement::words(&query.to_ascii_lowercase());
        if terms.is_empty() {
            return Ok(());
        }
        let mut root = index.db.prepare_cached(
            "SELECT s.id,s.first_line,s.last_line,s.name FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=? AND f.digest=? AND s.first_line<=?4 AND s.last_line>=?4
             ORDER BY s.last_line-s.first_line,s.id LIMIT 1")?;
        let mut beam = Vec::new();
        let mut roots = HashSet::new();
        for (rank, seed) in seeds
            .iter()
            .filter(|s| s.origin == Origin::Search)
            .take(8)
            .enumerate()
        {
            let f = &self.files[seed.file];
            let Some(node) = root
                .query_row(
                    params![self.project, f.path, f.hash, seed.start as i64],
                    |r| {
                        Ok(Symbol {
                            id: r.get(0)?,
                            file: seed.file,
                            start: r.get::<_, u32>(1)? as usize,
                            end: r.get::<_, u32>(2)? as usize,
                            name: r.get(3)?,
                        })
                    },
                )
                .optional()?
            else {
                continue;
            };
            if node.start == 0 || node.end > f.lines.len() || !roots.insert(node.id) {
                continue;
            }
            let score = 12 - rank as i32 + matches_query(&node.name, &terms) * 6;
            beam.push(Route {
                nodes: vec![node],
                sites: vec![],
                score,
            });
        }
        let mut calls = index.db.prepare_cached(
            "SELECT t.id,t.first_line,t.last_line,t.name,f.path,f.digest,c.line,c.returned,coalesce(c.confidence,0.55)
             FROM code_call c JOIN code_symbol t ON t.id=c.target JOIN code_file f ON f.id=t.file
             WHERE c.caller=? AND f.project=? AND c.target IS NOT NULL AND t.is_test=0
             ORDER BY c.returned DESC,c.confidence DESC,c.line,c.col,t.id LIMIT 16")?;
        let mut best = Vec::new();
        for _ in 0..3 {
            let mut next = Vec::new();
            for route in &beam {
                let from = route.nodes.last().unwrap();
                let mut rows = calls.query(params![from.id, self.project])?;
                while let Some(row) = rows.next()? {
                    let id = row.get::<_, i64>(0)?;
                    let site = row.get::<_, u32>(6)? as usize;
                    if !(from.start..=from.end).contains(&site)
                        || route.nodes.iter().any(|n| n.id == id)
                    {
                        continue;
                    }
                    let path: String = row.get(4)?;
                    let name: String = row.get(3)?;
                    let matched = matches_query(&name, &terms);
                    let returned = row.get::<_, bool>(7)?;
                    let cross = path != self.files[from.file].path;
                    let confidence = row.get::<_, f32>(8)?.clamp(0., 1.);
                    if matched == 0 && !returned && !cross && !roots.contains(&id) {
                        continue;
                    }
                    let score = route.score * 3 / 4
                        + matched * 8
                        + i32::from(returned) * 6
                        + i32::from(cross) * 3
                        + i32::from(roots.contains(&id)) * 5
                        + (confidence * 5.) as i32;
                    next.push((
                        score,
                        route,
                        site,
                        id,
                        path,
                        row.get::<_, String>(5)?,
                        name,
                        row.get::<_, u32>(1)? as usize,
                        row.get::<_, u32>(2)? as usize,
                    ));
                }
            }
            next.sort_by_key(|c| std::cmp::Reverse(c.0));
            let mut kept = Vec::new();
            let mut reached = HashSet::new();
            for (score, prev, site, id, path, digest, name, start, end) in next.into_iter().take(12)
            {
                if !reached.insert(id) {
                    continue;
                }
                let Some(file) = self.file(allowed, &path, Some(&digest))? else {
                    continue;
                };
                if start == 0 || start > end || end > self.files[file].lines.len() {
                    continue;
                }
                let mut r = prev.clone();
                r.nodes.push(Symbol {
                    id,
                    file,
                    name,
                    start,
                    end,
                });
                r.sites.push(site);
                r.score = score;
                kept.push(r);
                if kept.len() == 4 {
                    break;
                }
            }
            if kept.is_empty() {
                break;
            }
            best.extend(kept.iter().cloned());
            beam = kept;
        }
        best.sort_by_key(|r| std::cmp::Reverse(r.score));
        let mut emitted = HashSet::new();
        let mut parsed = HashMap::new();
        // Weak single-hop matches are already covered by the general graph pass.
        // Reserve the extra slots for chains or direct query matches.
        for route in best
            .iter()
            .filter(|r| {
                r.score >= 26
                    && (r.sites.len() >= 2
                        || matches_query(&r.nodes.last().unwrap().name, &terms) == 2)
            })
            .take(2)
        {
            let score = 76. + route.score.min(42) as f32;
            for (pair, &site) in route.nodes.windows(2).zip(&route.sites) {
                let (from, to) = (&pair[0], &pair[1]);
                if !emitted.insert((from.id, site, to.id)) {
                    continue;
                }
                for node in [from, to] {
                    parsed.entry(node.id).or_insert_with(|| {
                        let file = &self.files[node.file];
                        super::slice::Body::read(
                            Path::new(&file.path),
                            &file.lines[node.start - 1..node.end],
                        )
                    });
                }
                let (before, after) =
                    parsed[&from.id].through(site - from.start, &to.name, &parsed[&to.id]);
                for (node, role, mut offsets) in
                    [(from, Role::Call, before), (to, Role::Definition, after)]
                {
                    offsets.insert(if node.id == from.id {
                        site - node.start
                    } else {
                        0
                    });
                    let seed = Seed {
                        file: node.file,
                        start: node.start,
                        end: node.end,
                        symbol: to.name.clone(),
                        role,
                        origin: Origin::Companion,
                        confidence: 1.,
                        score,
                    };
                    if node.end - node.start <= 9 {
                        self.offer(&seed, node.start, node.end, score + 3.);
                    } else {
                        for offset in offsets.into_iter().take(8) {
                            let n = node.start + offset;
                            self.offer(&seed, n, n, score);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn a_hidden_or_changed_intermediate_stops_the_route() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        for (name, body) in [
            ("entry", "return forward(x)"),
            ("forward", "return finish(x)"),
            ("finish", "return x + 1"),
        ] {
            fs::write(
                root.join(format!("{name}.py")),
                format!("def {name}(x):\n    {body}\n"),
            )?;
        }
        git(&["add", "."]);
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        db.execute("UPDATE code_call SET target=(SELECT id FROM code_symbol WHERE name=code_call.name),returned=1",[])?;
        let run = |include: bool| -> Result<bool> {
            let mut allowed = HashSet::from(["entry.py".to_owned(), "finish.py".to_owned()]);
            if include {
                allowed.insert("forward.py".to_owned());
            }
            let mut plan = Plan {
                head: None,
                id: String::new(),
                project: project.into(),
                files: vec![],
                items: vec![],
                trace_items: vec![],
                limit: 12,
                semantic: false,
                offline: false,
            };
            let file = plan.file(&allowed, "entry.py", None)?.unwrap();
            let seed = Seed {
                file,
                start: 1,
                end: 2,
                role: Role::Definition,
                symbol: "entry".into(),
                origin: Origin::Search,
                confidence: 1.,
                score: 100.,
            };
            plan.routes(&index, &allowed, &[seed], "entry to finish")?;
            Ok(plan
                .items
                .iter()
                .any(|item| plan.files[item.file].path == "finish.py" && item.end == 2))
        };
        assert!(run(true)?);
        assert!(!run(false)?);
        fs::write(root.join("forward.py"), "def forward(x): return 0\n")?;
        assert!(!run(true)?);
        Ok(())
    }
}
