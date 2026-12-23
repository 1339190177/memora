//! Follow a property from a forwarding method to the site which consumes
//! it. Both files must already have passed the plan's visibility checks.
//! No edges inferred by name are persisted or exposed as resolved calls.
use super::{candidates::Seed, *};

const LINKS: &str = "
SELECT s.name, s.qualified, c.line, t.qualified, target.path, target.digest,
       r.name, r.kind, r.line, s.id
FROM code_file f
JOIN code_symbol s ON s.file=f.id
JOIN code_call c ON c.caller=s.id AND c.name=s.name
JOIN code_symbol t ON t.id=c.target AND t.name=c.name
JOIN code_file target ON target.id=t.file
JOIN code_rel r ON r.src=t.id AND r.kind IN ('READS_FIELD','WRITES_FIELD')
WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND target.project=f.project
AND t.id!=s.id AND c.forwarded IS NULL AND c.declared IS NULL
AND s.is_test=0 AND t.is_test=0
ORDER BY s.id,c.line,r.line,r.name";

// Same-name field reads are potential accessors. A call with the same
// name on the same line is also evidence of an option passed downstream.
const READS: &str = "
SELECT s.name,s.first_line,s.last_line,r.name,r.line,
    EXISTS (SELECT 1 FROM code_call c WHERE c.caller=s.id AND c.line=r.line AND c.name=r.name)
FROM code_file f JOIN code_symbol s ON s.file=f.id
JOIN code_rel r ON r.src=s.id AND r.kind='READS_FIELD'
WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.is_test=0
AND s.kind='function' AND (s.name=r.name OR EXISTS (
 SELECT 1 FROM code_call c WHERE c.caller=s.id AND c.line=r.line AND c.name=r.name))
ORDER BY s.id,r.line,r.name";

fn related_names(a: &str, b: &str) -> bool {
    let left = crate::search::terms(a);
    let right = crate::search::terms(b);
    left.split_whitespace()
        .any(|part| right.split_whitespace().any(|s| s == part))
}

impl Plan {
    pub(super) fn forwarding(
        &mut self,
        index: &CodeIndex<'_>,
        seeds: &[Seed],
        q: &str,
        layouts: &Layouts,
    ) -> Result<()> {
        let search = seeds.iter().filter(|s| s.origin == Origin::Search);
        let Some(top) = search.clone().next() else {
            return Ok(());
        };
        let direct: HashSet<_> = search
            .clone()
            .map(|s| (s.file, s.symbol.as_str()))
            .collect();
        let mut calls = index.db.prepare_cached(
            "
            SELECT c.name,c.target FROM code_file f JOIN code_symbol s ON s.file=f.id
            JOIN code_call c ON c.caller=s.id
            WHERE f.project=? AND f.path=? AND f.digest=? AND s.name=?
            AND c.line BETWEEN ? AND ? ORDER BY c.line,c.col",
        )?;
        let mut called = HashSet::new();
        let mut roots = HashSet::new();
        let mut files = BTreeSet::new();
        for (rank, s) in search.enumerate() {
            files.insert(s.file);
            let f = &self.files[s.file];
            let mut rows = calls.query(params![
                self.project,
                f.path,
                f.hash,
                s.symbol,
                s.start as i64,
                s.end as i64
            ])?;
            while let Some(row) = rows.next()? {
                called.insert(row.get::<_, String>(0)?);
                if rank == 0
                    && let Some(id) = row.get::<_, Option<i64>>(1)?
                {
                    roots.insert(id);
                }
            }
        }
        let prose = crate::search::affirmative_prose(q);
        let explicit: HashSet<_> = prose
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .collect();
        let upper = self
            .items
            .iter()
            .filter(|e| e.origin != Origin::Explicit && e.score.is_finite())
            .map(|e| e.score)
            .fold(top.score, f32::max);
        let mut links = index.db.prepare_cached(LINKS)?;
        let mut reads = index.db.prepare_cached(READS)?;
        let mut joint = index.db.prepare_cached(
            "
          SELECT s.id, a.name, a.line
          FROM code_file f JOIN code_symbol s ON s.file=f.id
          JOIN code_rel a ON a.src=s.id AND a.kind='READS_FIELD'
          WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.is_test=0
          ORDER BY s.id,a.line,a.name",
        )?;
        let mut edges = index.db.prepare_cached(
            "
            SELECT s.qualified, s.name, t.name, c.line
            FROM code_file f JOIN code_symbol s ON s.file=f.id
            JOIN code_call c ON c.caller=s.id JOIN code_symbol t ON t.id=c.target
            WHERE f.project=? AND f.path=? AND f.digest=? AND t.file=f.id AND t.id!=s.id
            AND s.is_test=0 AND t.is_test=0 AND c.forwarded IS NULL AND c.declared IS NULL
            ORDER BY s.id,c.line,t.id",
        )?;
        let mut wrapped = index.db.prepare_cached(
            "
          SELECT s.qualified,t.name,c.line,d.line FROM code_file f
          JOIN code_symbol s ON s.file=f.id
          JOIN code_call c ON c.caller=s.id
          JOIN code_symbol t ON c.target=t.id AND t.file=f.id AND t.id!=s.id
          JOIN code_call d ON d.caller=t.id AND d.name=t.name AND d.receiver!=''
          WHERE f.project=? AND f.path=? AND f.digest=? AND s.is_test=0 AND t.is_test=0
          ORDER BY s.id,t.id,c.line,d.line",
        )?;
        let mut offers = Vec::new();
        let mut accessors = HashMap::new();
        for file in files {
            let src = &self.files[file];
            if file == top.file {
                let mut rows = wrapped.query(params![self.project, src.path, src.hash])?;
                while let Some(row) = rows.next()? {
                    let Some((_owner, _)) = row.get_ref(0)?.as_str()?.rsplit_once("::") else {
                        continue;
                    };
                    let name = row.get_ref(1)?.as_str()?;
                    if !direct.iter().any(|&(i, n)| i != file && n == name)
                        || !related_names(name, &top.symbol)
                    {
                        continue;
                    }
                    for k in [2, 3] {
                        let start = row.get::<_, u32>(k)? as usize;
                        let end = if k == 2 {
                            structural::guard_end(layouts, src, start)
                        } else {
                            start
                        };
                        offers.push(Seed {
                            file,
                            start,
                            end,
                            symbol: name.into(),
                            origin: Origin::Companion,
                            role: Role::Call,
                            confidence: 1.,
                            score: upper,
                        });
                    }
                }
            }
            let mut rows = edges.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let Some((owner, _)) = row.get_ref(0)?.as_str()?.rsplit_once("::") else {
                    continue;
                };
                let caller = row.get_ref(1)?.as_str()?;
                let callee = row.get_ref(2)?.as_str()?;
                let line = row.get::<_, u32>(3)? as usize;
                if !direct.contains(&(file, caller)) || !direct.contains(&(file, callee)) {
                    continue;
                }
                let parts = crate::search::terms(owner);
                let name = crate::search::terms(callee);
                if parts.split_whitespace().any(|w| explicit.contains(w))
                    && name.split_whitespace().any(|w| explicit.contains(w))
                {
                    offers.push(Seed {
                        file,
                        start: line,
                        end: line,
                        symbol: callee.into(),
                        origin: Origin::Companion,
                        role: Role::Call,
                        confidence: 1.,
                        score: upper,
                    });
                }
            }
            let mut rows = links.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let path = row.get_ref(4)?.as_str()?;
                let digest = row.get_ref(5)?.as_str()?;
                let Some(dest) = self
                    .files
                    .iter()
                    .position(|f| f.path == path && f.hash == digest)
                else {
                    continue;
                };
                let name = row.get_ref(0)?.as_str()?;
                let field = row.get_ref(6)?.as_str()?;
                let owner = |column| -> Result<Option<&str>> {
                    Ok(row
                        .get_ref(column)?
                        .as_str()?
                        .rsplit_once("::")
                        .map(|p| p.0))
                };
                let owners = owner(1)?.zip(owner(3)?).is_some_and(|(a, b)| {
                    a != b
                        && explicit.contains(a.to_ascii_lowercase().as_str())
                        && explicit.contains(b.to_ascii_lowercase().as_str())
                });
                let rooted = roots.contains(&row.get::<_, i64>(9)?);
                let property =
                    direct.contains(&(dest, field)) && field != name && related_names(name, field);
                if !(owners && name == field
                    || property
                    || rooted && name != field && related_names(name, field))
                {
                    continue;
                }
                let score = if rooted { upper } else { top.score };
                let role = if row.get_ref(7)?.as_str()? == "WRITES_FIELD" {
                    Role::Write
                } else {
                    Role::Read
                };
                for (file, start, role) in [
                    (file, row.get::<_, i64>(2)? as usize, Role::Call),
                    (dest, row.get::<_, i64>(8)? as usize, role),
                ] {
                    offers.push(Seed {
                        file,
                        start,
                        end: start,
                        symbol: name.into(),
                        origin: Origin::Companion,
                        role,
                        confidence: 1.,
                        score,
                    });
                }
            }
            let mut rows = joint.query(params![self.project, src.path, src.hash])?;
            // Group by statement, without the quadratic self join on fields.
            let mut previous: Option<(i64, usize, Option<String>)> = None;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(1)?.as_str()?;
                if !direct.contains(&(file, name)) {
                    continue;
                }
                let id = row.get::<_, i64>(0)?;
                let start = row.get::<_, u32>(2)? as usize;
                if let Some((last, line, first)) = &previous
                    && *last == id
                    && *line == start
                {
                    if let Some(symbol) = first.clone() {
                        offers.push(Seed {
                            file,
                            start,
                            end: start,
                            symbol,
                            role: Role::Read,
                            origin: Origin::Companion,
                            confidence: 1.,
                            score: upper,
                        });
                        previous = Some((id, start, None));
                    }
                } else {
                    previous = Some((id, start, Some(name.to_owned())));
                }
            }
            let mut rows = reads.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(3)?.as_str()?;
                let line = row.get::<_, i64>(4)? as usize;
                let seed = Seed {
                    file,
                    start: line,
                    end: line,
                    symbol: name.into(),
                    origin: Origin::Companion,
                    role: Role::Read,
                    confidence: 1.,
                    score: top.score,
                };
                if row.get::<_, bool>(5)? && direct.contains(&(file, name)) {
                    offers.push(seed);
                } else if name == row.get_ref(0)?.as_str()? && called.contains(name) {
                    let start = row.get::<_, i64>(1)? as usize;
                    let end = row.get::<_, i64>(2)? as usize;
                    accessors
                        .entry(name.to_owned())
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some((seed, start, end)));
                }
            }
        }
        let mut accessors = accessors.into_values().flatten().collect::<Vec<_>>();
        accessors.sort_by_key(|(s, _, _)| (s.file, s.start));
        for (mut seed, start, end) in accessors {
            seed.score = upper;
            self.offer(&seed, start, end, seed.score);
            offers.push(seed);
        }
        for seed in offers {
            self.offer(&seed, seed.start, seed.end, seed.score);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolved_forwarding_requires_both_visible_owners_and_current_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        std::fs::write(
            root.join("view.rs"),
            "struct View { inner: Config }\nimpl View {\n fn compact(&mut self, on: bool) {\n self.inner.compact(on);\n }\n}",
        )?;
        std::fs::write(
            root.join("config.rs"),
            "struct Config { compact: bool }\nimpl Config {\n fn compact(&mut self, on: bool) {\n self.compact = on;\n }\n}",
        )?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        db.execute("UPDATE code_call SET target=(SELECT id FROM code_symbol WHERE qualified='Config::compact' AND kind='function') WHERE name='compact'",[])?;
        let run = |q: &str, visible: bool| -> Result<Vec<(usize, usize)>> {
            let mut plan = Plan {
                head: None,
                id: String::new(),
                project: project.into(),
                files: vec![],
                items: vec![],
                limit: 2,
                semantic: false,
                offline: false,
            };
            let allowed = HashSet::from(["view.rs".to_owned(), "config.rs".to_owned()]);
            let file = plan.file(&allowed, "view.rs", None)?.unwrap();
            if visible {
                plan.file(&allowed, "config.rs", None)?;
            }
            let seed = Seed {
                file,
                start: 1,
                end: 1,
                symbol: "View".into(),
                origin: Origin::Search,
                role: Role::Definition,
                score: 1.,
                confidence: 1.,
            };
            plan.forwarding(&index, &[seed], q, &Layouts::default())?;
            Ok(plan.items.iter().map(|e| (e.file, e.start)).collect())
        };
        assert_eq!(run("View 如何转发给 Config", true)?, [(0, 4), (1, 4)]);
        assert!(run("View without Config", true)?.is_empty());
        assert!(run("View via Config", false)?.is_empty());
        std::fs::write(root.join("config.rs"), "struct Config;")?;
        assert!(run("View via Config", true)?.is_empty());
        Ok(())
    }
}
