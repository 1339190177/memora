use super::{candidates::Seed, *};

impl Plan {
    pub(super) fn expand(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        seeds: &mut Vec<Seed>,
    ) -> Result<()> {
        let mut find = index.db.prepare_cached(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=? AND f.path=? AND f.digest=? AND s.first_line<=? AND s.last_line>=?
            ORDER BY s.last_line-s.first_line,s.id LIMIT 1",
        )?;
        let mut callers = index.db.prepare_cached(
            "SELECT f.path,f.digest,c.line,coalesce(c.confidence,0.6)
            FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
            WHERE c.target=? AND f.project=? ORDER BY c.confidence DESC,c.caller,c.line LIMIT 3",
        )?;
        let mut more = vec![];
        for seed in seeds.iter().take(8) {
            let file = &self.files[seed.file];
            let Some(id) = find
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
            else {
                continue;
            };
            let mut rows = callers.query(params![id, self.project])?;
            while let Some(r) = rows.next()? {
                let path: String = r.get(0)?;
                let Some(file) = self.file(allowed, &path, Some(&r.get::<_, String>(1)?))? else {
                    continue;
                };
                let n = r.get::<_, i64>(2)? as usize;
                let confidence = r.get::<_, f32>(3)?;
                more.push(Seed {
                    file,
                    start: n.saturating_sub(1).max(1),
                    end: n + 2,
                    symbol: seed.symbol.clone(),
                    origin: Origin::Graph,
                    score: seed.score * 0.76 + confidence * 5.,
                    confidence,
                    role: Role::Call,
                });
            }
        }
        seeds.extend(more);
        Ok(())
    }
}
