//! Verified symbol hits and their immediate resolved neighbours. A relation's
//! line belongs to the source of the edge, even when traversed backwards.
use super::{candidates::Seed, *};

impl Plan {
    pub(in crate::navigation::compact) fn anchors(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        q: &str,
        result: &Results,
        graph: bool,
    ) -> Result<Vec<Seed>> {
        let mut seeds = vec![];
        for name in q.split(|c: char| c.is_whitespace() || "`'\"()[],，？?".contains(c)) {
            if allowed.contains(name)
                && let Some(file) = self.file(allowed, name, None)?
            {
                seeds.push(Seed {
                    file,
                    start: 1,
                    end: 1,
                    symbol: name.to_owned(),
                    origin: Origin::Explicit,
                    score: 1.,
                    confidence: 1.,
                    role: Role::Definition,
                });
            }
        }
        for (rank, h) in result.hits.iter().enumerate() {
            let loc = &h.location;
            let Some(hash) = result.checked.get(&loc.path).and_then(|v| v.as_deref()) else {
                continue;
            };
            if loc.start == 0 || loc.end < loc.start {
                continue;
            }
            let Some(file) = self.file(allowed, &loc.path, Some(hash))? else {
                continue;
            };
            let score = 1. / (1. + rank as f32).sqrt();
            seeds.push(Seed {
                file,
                start: loc.start,
                end: loc.end,
                symbol: loc.name.clone(),
                origin: Origin::Search,
                score,
                confidence: 1.,
                role: Role::Definition,
            });
        }
        // Include non-indexed, tracked documents without running the legacy
        // source heuristics or promoting a file just for being a document.
        let mut docs = allowed
            .iter()
            .filter(|p| crate::navigation::category(p) == "document")
            .collect::<Vec<_>>();
        docs.sort_by_key(|p| (p.len(), p.as_str()));
        let mut bytes = 0;
        for path in docs.into_iter().take(24) {
            if bytes >= 512 * 1024 {
                break;
            }
            if let Some(file) = self.file(allowed, path, None)? {
                bytes += self.files[file]
                    .lines
                    .iter()
                    .map(|l| l.len() + 1)
                    .sum::<usize>();
            }
        }
        if !graph {
            return Ok(seeds);
        }
        // The existing longer directed route experiment is independently opt-in.
        if std::env::var("MEMORA_EVIDENCE_ROUTES").as_deref() == Ok("1") {
            self.routes(index, allowed, &seeds, q)?;
            for e in self.items.drain(..) {
                seeds.push(Seed {
                    file: e.file,
                    start: e.start,
                    end: e.end,
                    symbol: e.symbol,
                    origin: Origin::Graph,
                    score: 1.,
                    confidence: e.confidence,
                    role: e.role,
                });
            }
        }
        let mut root = index.db.prepare_cached(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=? AND f.digest=? AND s.first_line<=?4 AND s.last_line>=?4
             ORDER BY s.last_line-s.first_line,s.id LIMIT 1",
        )?;
        let mut edges=index.db.prepare_cached(
            "WITH adjacent(dst,line,incoming,confidence,call) AS (
               SELECT * FROM (SELECT caller,line,1,confidence,1 FROM code_call WHERE target=?1 ORDER BY rowid LIMIT 16)
               UNION ALL SELECT * FROM (SELECT target,line,0,confidence,1 FROM code_call WHERE caller=?1 AND target IS NOT NULL ORDER BY rowid LIMIT 16)
               UNION ALL SELECT * FROM (SELECT src,line,1,confidence,0 FROM code_rel WHERE target=?1 ORDER BY rowid LIMIT 16)
               UNION ALL SELECT * FROM (SELECT target,line,0,confidence,0 FROM code_rel WHERE src=?1 AND target IS NOT NULL ORDER BY rowid LIMIT 16))
             SELECT f.path,f.digest,s.name,s.first_line,s.last_line,a.line,a.incoming,coalesce(a.confidence,0.5),s.is_test,a.call
             FROM adjacent a JOIN code_symbol s ON s.id=a.dst JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND s.id!=?1 ORDER BY 8 DESC,s.id,a.line,a.incoming LIMIT 12")?;
        let mut seen = HashSet::new();
        let mut extra = vec![];
        for seed in seeds.iter().filter(|s| s.origin == Origin::Search).take(12) {
            let f = &self.files[seed.file];
            let Some(id) = root
                .query_row(
                    params![self.project, f.path, f.hash, seed.start as i64],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let mut rows = edges.query(params![id, self.project])?;
            while let Some(r) = rows.next()? {
                let path: String = r.get(0)?;
                let Some(file) = self.file(allowed, &path, Some(&r.get::<_, String>(1)?))? else {
                    continue;
                };
                let start = r.get::<_, u32>(3)? as usize;
                let end = r.get::<_, u32>(4)? as usize;
                let line = r.get::<_, u32>(5)? as usize;
                let incoming: bool = r.get(6)?;
                let site = if incoming { file } else { seed.file };
                if start == 0
                    || start > end
                    || end > self.files[file].lines.len()
                    || line == 0
                    || !(if incoming {
                        start..=end
                    } else {
                        seed.start..=seed.end
                    })
                    .contains(&line)
                {
                    continue;
                }
                let confidence = r.get::<_, f32>(7)?.clamp(0., 1.);
                let test: bool = r.get(8)?;
                let symbol: String = r.get(2)?;
                let score = seed.score * confidence / 2.;
                extra.push(Seed {
                    file: site,
                    start: line,
                    end: line,
                    symbol: seed.symbol.clone(),
                    origin: Origin::Graph,
                    confidence,
                    score,
                    role: if incoming && test {
                        Role::Test
                    } else if r.get::<_, bool>(9)? {
                        Role::Call
                    } else {
                        Role::Use
                    },
                });
                extra.push(Seed {
                    file,
                    start,
                    end,
                    symbol,
                    origin: Origin::Graph,
                    confidence,
                    score,
                    role: if test { Role::Test } else { Role::Definition },
                });
            }
        }
        seeds.extend(extra);
        self.indexed_sites(index, q, &mut seeds)?;
        Ok(seeds)
    }
}

// Resolve field roles by indexed symbol id. Only consume relationships whose
// endpoints are already verified for this request. Same-spelled fields in
// other classes do not share votes.
impl Plan {
    pub(super) fn indexed_sites(
        &self,
        index: &CodeIndex<'_>,
        q: &str,
        seeds: &mut Vec<Seed>,
    ) -> Result<()> {
        let mut tests=index.db.prepare_cached(
            "SELECT s.first_line,s.last_line,s.name FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=? AND f.digest=? AND s.is_test=1 ORDER BY s.first_line,s.id LIMIT 2048")?;
        let mut refs=index.db.prepare_cached(
            "SELECT t.id,t.name,d.path,d.digest,r.line,r.kind,coalesce(r.confidence,0.5)
             FROM code_file f JOIN code_symbol s ON s.file=f.id JOIN code_rel r ON r.src=s.id
             JOIN code_symbol t ON t.id=r.target JOIN code_file d ON d.id=t.file
             WHERE f.project=?1 AND d.project=?1 AND f.path=?2 AND f.digest=?3
             AND r.kind IN ('READS_FIELD','WRITES_FIELD') AND r.line BETWEEN s.first_line AND s.last_line
             ORDER BY r.line,t.id,r.kind LIMIT 4096")?;
        let terms = crate::search::terms(q);
        let words = terms.split_whitespace().collect::<HashSet<_>>();
        let mut fields = std::collections::BTreeMap::<i64, Vec<Seed>>::new();
        for (file, f) in self.files.iter().enumerate() {
            let mut rows = tests.query(params![self.project, f.path, f.hash])?;
            while let Some(row) = rows.next()? {
                let start = row.get::<_, u32>(0)? as usize;
                let end = row.get::<_, u32>(1)? as usize;
                if start == 0 || start > end || end > f.lines.len() {
                    continue;
                }
                seeds.push(Seed {
                    file,
                    start,
                    end,
                    symbol: row.get(2)?,
                    role: Role::Test,
                    origin: Origin::Companion,
                    confidence: 1.,
                    score: 0.,
                });
            }
            let mut rows = refs.query(params![self.project, f.path, f.hash])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(1)?;
                let parts = crate::search::terms(&name);
                let count = parts.split_whitespace().count();
                let matches = parts
                    .split_whitespace()
                    .filter(|s| words.contains(s))
                    .count();
                if matches == 0 {
                    continue;
                }
                let path: String = row.get(2)?;
                let hash: String = row.get(3)?;
                if !self.files.iter().any(|f| f.path == path && f.hash == hash) {
                    continue;
                }
                let line = row.get::<_, u32>(4)? as usize;
                let role = if row.get::<_, String>(5)? == "READS_FIELD" {
                    Role::Read
                } else {
                    Role::Write
                };
                let confidence = row.get::<_, f32>(6)?.clamp(0., 1.);
                fields.entry(row.get(0)?).or_default().push(Seed {
                    file,
                    start: line,
                    end: line,
                    symbol: name,
                    role,
                    origin: Origin::Graph,
                    confidence,
                    score: confidence * matches as f32 / count as f32,
                });
            }
        }
        for sites in fields.into_values() {
            if sites.iter().any(|s| s.role == Role::Read)
                && sites.iter().any(|s| s.role == Role::Write)
            {
                seeds.extend(sites);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_pairs_require_the_same_verified_target_and_owner() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../../schema.sql"))?;
        db.execute_batch("
            INSERT INTO code_file VALUES (1,'p','a.rs','live'),(2,'p','b.rs','live');
            INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls) VALUES
            (1,1,'size','A::size','field',1,1,'','[]'),
            (2,1,'size','B::size','field',2,2,'','[]'),
            (3,2,'fill','fill','function',1,2,'','[]');
            INSERT INTO code_rel(src,kind,name,line,target) VALUES
            (3,'READS_FIELD','size',1,1),(3,'WRITES_FIELD','size',2,2);")?;
        let index = CodeIndex::new(&db, "p");
        let mut plan = Plan {
            head: None,
            id: String::new(),
            project: "p".into(),
            files: ["a.rs", "b.rs"]
                .map(|p| File {
                    path: p.into(),
                    hash: "live".into(),
                    lines: vec!["a".into(), "b".into()],
                })
                .into(),
            items: vec![],
            trace_items: vec![],
            limit: 2,
            semantic: false,
            offline: false,
        };
        let mut seeds = vec![];
        plan.indexed_sites(&index, "size", &mut seeds)?;
        assert!(seeds.is_empty());
        db.execute("UPDATE code_rel SET target=1", [])?;
        plan.indexed_sites(&index, "size", &mut seeds)?;
        assert_eq!(seeds.len(), 2);
        for i in 0..2 {
            seeds.clear();
            plan.files[i].hash = "changed".into();
            plan.indexed_sites(&index, "size", &mut seeds)?;
            assert!(seeds.is_empty());
            plan.files[i].hash = "live".into();
        }
        Ok(())
    }
}
