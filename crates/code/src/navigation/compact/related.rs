//! A resolved import can point to a constant or mapping with no graph node.
//! For dynamically dispatched methods also consider other exact definitions.
use super::{candidates::Seed, *};

impl Plan {
    pub(super) fn related(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        q: &str,
        seeds: &mut Vec<Seed>,
    ) -> Result<()> {
        let terms = supplement::words(&q.to_ascii_lowercase());
        let mut imports = index.db.prepare_cached(
            "SELECT t.path,t.digest,i.local,i.original FROM code_import i
             JOIN code_file f ON f.id=i.file JOIN code_file t ON t.id=i.target
             WHERE f.project=?1 AND t.project=?1 AND f.path=?2 AND f.digest=?3
             ORDER BY i.line,i.local LIMIT 128",
        )?;
        let mut seen = HashSet::new();
        let mut links = Vec::new();
        for seed in seeds.iter().take(16) {
            if !seen.insert(seed.file) {
                continue;
            }
            let f = &self.files[seed.file];
            let mut rows = imports.query(params![self.project, f.path, f.hash])?;
            while let Some(row) = rows.next()? {
                let local: String = row.get(2)?;
                let parts = crate::search::terms(&local);
                if !parts
                    .split_whitespace()
                    .any(|s| s.len() >= 5 && terms.contains(s))
                {
                    continue;
                }
                let original: String = row.get(3)?;
                let name = if original.is_empty() || original == "default" {
                    local.clone()
                } else {
                    original
                };
                links.push((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    name,
                    seed.file,
                    local,
                ));
            }
        }
        let mut scanned = HashSet::new();
        for (path, hash, name, source, local) in links.into_iter().take(24) {
            // Keep the importing branch together with a mapping or constant.
            if local.contains('_') && local.bytes().all(|b| !b.is_ascii_lowercase()) {
                for (i, _) in self.files[source]
                    .lines
                    .iter()
                    .enumerate()
                    .take(4096)
                    .filter(|(_, line)| {
                        line.len() <= 512
                            && line.contains(&local)
                            && (line.contains(" = ") || line.contains('('))
                    })
                    .take(3)
                {
                    seeds.push(Seed {
                        file: source,
                        start: i + 1,
                        end: i + 1,
                        symbol: local.clone(),
                        role: Role::Use,
                        origin: Origin::Companion,
                        confidence: 1.,
                        score: 125.,
                    });
                }
            }
            if !scanned.insert((path.clone(), name.clone())) || name.len() < 5 {
                continue;
            }
            let Some(file) = self.file(allowed, &path, Some(&hash))? else {
                continue;
            };
            for (i, line) in self.files[file]
                .lines
                .iter()
                .enumerate()
                .take(4096)
                .filter(|(_, line)| line.len() <= 512 && line.contains(&name))
                .take(5)
            {
                let n = i + 1;
                seeds.push(Seed {
                    file,
                    start: n,
                    end: n,
                    symbol: name.clone(),
                    role: Role::Use,
                    origin: Origin::Companion,
                    confidence: 1.,
                    score: if line.contains('[') || line.contains(" = ") {
                        112.
                    } else {
                        83.
                    },
                });
            }
        }
        let mut definitions = index.db.prepare_cached(
            "SELECT f.path,f.digest,s.first_line,s.last_line,s.name FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE s.name=? COLLATE NOCASE AND f.project=?
             AND s.is_test=0 AND s.last_line>s.first_line ORDER BY s.id LIMIT 9",
        )?;
        let mut names = HashSet::new();
        for name in q
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| s.len() >= 6 && terms.contains(&s.to_ascii_lowercase()) && names.insert(*s))
            .take(12)
        {
            let rows = definitions
                .query_map(params![name, self.project], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? as usize,
                        row.get::<_, i64>(3)? as usize,
                        row.get::<_, String>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if rows.len() > 8 {
                continue;
            }
            for (path, hash, start, end, symbol) in rows {
                if supplement::test_file(&path) {
                    continue;
                }
                let Some(file) = self.file(allowed, &path, Some(&hash))? else {
                    continue;
                };
                if seeds.iter().any(|s| s.file == file && s.start == start) {
                    continue;
                }
                seeds.push(Seed {
                    file,
                    start,
                    end: end.min(start + 16),
                    symbol,
                    role: Role::Definition,
                    origin: Origin::Companion,
                    confidence: 1.,
                    score: 85.,
                });
            }
        }
        Ok(())
    }
}
