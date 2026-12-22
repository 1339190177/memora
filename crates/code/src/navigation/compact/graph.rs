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
          SELECT s.id,f.path,f.digest,s.name,s.first_line,s.last_line,a.line,a.incoming,coalesce(a.confidence,0.55)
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
                let symbol = r.get::<_, String>(3)?;
                let line = self.files[site].lines[n - 1].trim();
                let control = if ["if ", "return ", "defer ", "await "]
                    .iter()
                    .any(|p| line.contains(p))
                {
                    6.
                } else {
                    0.
                };
                links.push(Seed {
                    file: site,
                    start: n.saturating_sub(1).max(1),
                    end: n + 2,
                    symbol: symbol.clone(),
                    origin: Origin::Graph,
                    score: score + control,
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
