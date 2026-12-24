//! Multi-source BFS. A collision between two anchor frontiers reconstructs
//! the shortest observed bridge, including the actual reference lines.
use super::{candidates::Seed, *};

#[derive(Clone, Copy)]
struct Node {
    file: usize,
    root: i64,
    depth: usize,
    score: f32,
    parent: Option<(i64, usize)>,
}

impl Plan {
    pub(super) fn expand(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        seeds: &mut Vec<Seed>,
    ) -> Result<()> {
        // Use a work bound, independent of machine load and OS page cache.
        const NODE_LIMIT: usize = 48;
        let mut find = index.db.prepare_cached(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=? AND f.path=? AND f.digest=? AND s.first_line<=? AND s.last_line>=?
            ORDER BY s.last_line-s.first_line,s.id LIMIT 1",
        )?;
        let mut queue = VecDeque::new();
        let mut nodes = HashMap::new();
        for seed in seeds.iter().take(8) {
            let file = &self.files[seed.file];
            if let Some(id) = find
                .query_row(
                    params![
                        self.project,
                        file.path,
                        file.hash,
                        seed.start as i64,
                        seed.start as i64
                    ],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                if nodes.contains_key(&id) {
                    continue;
                }
                nodes.insert(
                    id,
                    Node {
                        root: id,
                        file: seed.file,
                        score: seed.score,
                        depth: 0,
                        parent: None,
                    },
                );
                queue.push_back(id);
            }
        }
        let mut edges=index.db.prepare_cached("WITH adjacent(dst,line,incoming,confidence) AS (
          SELECT * FROM (SELECT caller,line,1,confidence FROM code_call WHERE target=?1 ORDER BY rowid LIMIT 5)
          UNION ALL SELECT * FROM (SELECT target,line,0,confidence FROM code_call WHERE caller=?1 AND target IS NOT NULL ORDER BY rowid LIMIT 5)
          UNION ALL SELECT * FROM (SELECT src,line,1,confidence FROM code_rel WHERE target=?1 ORDER BY rowid LIMIT 3)
          UNION ALL SELECT * FROM (SELECT target,line,0,confidence FROM code_rel WHERE src=?1 AND target IS NOT NULL ORDER BY kind,name,receiver,line LIMIT 3))
          SELECT s.id,f.path,f.digest,
                 CASE WHEN a.incoming THEN (SELECT name FROM code_symbol WHERE id=?1) ELSE s.name END,
                 s.first_line,s.last_line,a.line,a.incoming,coalesce(a.confidence,0.55)
          FROM adjacent a JOIN code_symbol s ON s.id=a.dst JOIN code_file f ON f.id=s.file
          WHERE f.project=?2 AND s.id!=?1 ORDER BY 9 DESC,s.id,a.line,a.incoming LIMIT 6")?;
        let mut links = vec![];
        let mut bridges = HashSet::new();
        while let Some(id) = queue.pop_front() {
            if nodes.len() >= NODE_LIMIT {
                break;
            }
            let node = nodes[&id];
            let mut rows = edges.query(params![id, self.project])?;
            while let Some(r) = rows.next()? {
                if nodes.len() >= NODE_LIMIT {
                    break;
                }
                let dest = r.get::<_, i64>(0)?;
                let path: String = r.get(1)?;
                let Some(file) = self.file(allowed, &path, Some(&r.get::<_, String>(2)?))? else {
                    continue;
                };
                let n = r.get::<_, i64>(6)? as usize;
                let incoming: bool = r.get(7)?;
                let site = if incoming { file } else { node.file };
                if n == 0 || n > self.files[site].lines.len() {
                    continue;
                }
                let confidence = r.get::<_, f32>(8)?.clamp(0., 1.);
                let score = node.score * 0.8 + confidence * 7.;
                let k = links.len();
                // The site references the target in either traversal direction.
                // Match the unqualified key used by direct definition seeds.
                let target = r.get_ref(3)?.as_str()?;
                let symbol = target.rsplit("::").next().unwrap_or(target).to_owned();
                links.push(Seed {
                    file: site,
                    start: n.saturating_sub(1).max(1),
                    end: n + 2,
                    symbol: symbol.clone(),
                    origin: Origin::Graph,
                    score,
                    confidence,
                    role: Role::Call,
                });
                if !incoming {
                    let start = r.get::<_, i64>(4)? as usize;
                    links.push(Seed {
                        file,
                        start,
                        end: (r.get::<_, i64>(5)? as usize).min(start + 15),
                        symbol,
                        origin: Origin::Graph,
                        score: score - 3.,
                        confidence,
                        role: Role::Definition,
                    });
                }
                if let Some(other) = nodes.get(&dest) {
                    if other.root != node.root {
                        bridges.insert(k);
                        for mut cursor in [node, *other] {
                            while let Some((parent, edge)) = cursor.parent {
                                bridges.insert(edge);
                                cursor = nodes[&parent];
                            }
                        }
                    }
                } else {
                    nodes.insert(
                        dest,
                        Node {
                            file,
                            root: node.root,
                            depth: node.depth + 1,
                            score,
                            parent: Some((id, k)),
                        },
                    );
                    if node.depth == 0 {
                        queue.push_back(dest);
                    }
                }
            }
        }
        for k in bridges {
            links[k].score += 12. * links[k].confidence;
        }
        seeds.extend(links);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_pair_the_site_with_its_target() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("a.py"),
            "from b import scale_value\ndef render(x):\n    return scale_value(x)\n",
        )?;
        std::fs::write(root.join("b.py"), "def scale_value(x):\n    return x * 2\n")?;
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let allowed = HashSet::from(["a.py".to_owned(), "b.py".to_owned()]);
        for (path, start, symbol) in [("a.py", 2, "render"), ("b.py", 1, "scale_value")] {
            let mut plan = Plan {
                head: None,
                id: String::new(),
                project: index.project.into(),
                files: vec![],
                items: vec![],
                trace_items: vec![],
                limit: 2,
                semantic: false,
                offline: false,
            };
            let mut seeds = vec![Seed {
                file: plan.file(&allowed, path, None)?.unwrap(),
                start,
                end: start + 1,
                symbol: symbol.into(),
                origin: Origin::Search,
                score: 100.,
                confidence: 1.,
                role: Role::Definition,
            }];
            plan.expand(&index, &allowed, &mut seeds)?;
            let sites: Vec<_> = seeds
                .iter()
                .filter(|s| {
                    s.role == Role::Call
                        && plan.files[s.file].path == "a.py"
                        && (s.start..=s.end).contains(&3)
                })
                .collect();
            assert!(!sites.is_empty(), "{path}");
            assert!(sites.iter().all(|s| s.symbol == "scale_value"), "{path}");
        }
        Ok(())
    }
}
