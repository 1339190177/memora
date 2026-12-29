//! Recover short witnesses in files that have already passed the task snapshot checks.
//! Never promote a spelling match to a resolved graph edge.
use super::*;
use candidates::Seed;

pub(super) fn enabled(key: &str) -> bool {
    std::env::var(key).as_deref() == Ok("1")
}

impl Plan {
    // A qualified method can be below the search cutoff even when the correct
    // owner file is visible. Look up the declaration by its indexed name and
    // verify the owner and digest before using coordinates from the index.
    pub(super) fn named_sites(&mut self, index: &CodeIndex<'_>, q: &str) -> Result<()> {
        let (mut requested, prose) = crate::search::task_identifiers(q);
        requested.extend(
            prose
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|s| s.contains('_') && s.len() >= 3)
                .map(str::to_owned),
        );
        let prose = prose.to_ascii_lowercase();
        let words: HashSet<_> = prose
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|w| w.len() >= 3)
            .collect();
        let mut stmt = index.db.prepare_cached(
            "SELECT f.path,f.digest,s.first_line,s.last_line
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE s.qualified=?1 AND f.project=?2 AND s.kind='function' LIMIT 2",
        )?;
        for name in requested.into_iter().take(8) {
            let mut rows = stmt.query(params![name, self.project])?;
            let Some(row) = rows.next()? else { continue };
            let path = row.get_ref(0)?.as_str()?;
            let hash = row.get_ref(1)?.as_str()?;
            let Some(file) = self
                .files
                .iter()
                .position(|f| f.path == path && f.hash == hash)
            else {
                continue;
            };
            let (start, end) = (
                row.get::<_, u32>(2)? as usize,
                row.get::<_, u32>(3)? as usize,
            );
            if rows.next()?.is_some()
                || start == 0
                || start > end
                || end > self.files[file].lines.len()
            {
                continue;
            }
            let seed = Seed {
                file,
                start,
                end,
                symbol: name,
                role: Role::Definition,
                origin: Origin::Companion,
                confidence: 1.,
                score: 210.,
            };

            // Only keep short direct mentions in the named scope. This also
            // captures wrapped calls whose first argument is on the next line.
            let mut found = HashSet::new();
            for n in start + 1..=end.min(start + 192) {
                let line = self.files[file].lines[n - 1].trim();
                if line.len() > 512 || line.starts_with("//") || line.starts_with(['#', '*']) {
                    continue;
                }
                let lower = line.to_ascii_lowercase();
                let mut parts = lower.match_indices(['(', ':', '=']).filter_map(|(i, _)| {
                    let id = lower[..i]
                        .trim_end()
                        .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .next()?;
                    words.contains(id).then_some(id)
                });
                if let Some(id) = parts.find(|id| found.insert(id.to_string())) {
                    if found.len() == 1 {
                        self.offer(&seed, start, end.min(start + 1), seed.score);
                    }
                    let role = if lower.contains(&format!("{id}(")) {
                        Role::Call
                    } else {
                        Role::Definition
                    };
                    let last = if lower.ends_with('(') {
                        end.min(n + 1)
                    } else {
                        n
                    };
                    self.offer(
                        &Seed {
                            role,
                            symbol: seed.symbol.clone(),
                            ..seed
                        },
                        n,
                        last,
                        208.,
                    );
                    if found.len() >= 4 {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    // Prefer short, complementary witnesses over repeatedly spending the
    // prefix on surrounding text from just one role. Keep the existing MMR,
    // gap coalescing and final wire cost checks.
    pub(in super::super) fn cover_roles(&mut self) {
        let mut groups = HashMap::<&str, (u32, usize, bool)>::new();
        for e in &self.items {
            if e.origin != Origin::Companion || e.start != e.end || e.score < 60. {
                continue;
            }
            let g = groups.entry(&e.symbol).or_insert((0, e.file, false));
            g.0 |= 1 << e.role as u32;
            g.2 |= g.1 != e.file;
        }
        let paired = groups
            .into_iter()
            .filter_map(|(name, (roles, _, cross))| {
                (cross
                    && roles & (1 << Role::Call as u32) != 0
                    && roles & (1 << Role::Write as u32) != 0
                    && roles & (1 << Role::Read as u32) != 0
                    && roles & (1 << Role::Definition as u32) != 0)
                    .then(|| name.to_owned())
            })
            .collect::<HashSet<_>>();
        for e in &mut self.items {
            if e.origin == Origin::Companion && e.start == e.end && paired.contains(&e.symbol) {
                e.score = e.score.max(181.);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_sites_require_current_bytes_and_unambiguous_owners() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let path = "client.py";
        let source = "class Ledger:\n    def subtotal(self, invoice):\n        return net_charge(\n            invoice)\n";
        std::fs::write(root.join(path), source)?;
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
        let mut p = Plan {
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
        let q = "What does Ledger.subtotal pass to net_charge?";
        p.named_sites(&index, q)?;
        assert!(p.items.is_empty());
        p.file(&HashSet::from([path.to_owned()]), path, None)?;
        p.named_sites(&index, "Describe net_charge, exclude Ledger.subtotal")?;
        assert!(p.items.is_empty());
        p.named_sites(&index, q)?;
        assert!(
            p.items
                .iter()
                .any(|e| e.role == Role::Call && e.start == 3 && e.end == 4)
        );
        p.items.clear();
        p.files[0].hash = digest("new bytes");
        p.named_sites(&index, q)?;
        assert!(p.items.is_empty());
        p.files[0].hash = digest(source);
        std::fs::write(root.join("duplicate.py"), source)?;
        assert!(
            std::process::Command::new("git")
                .current_dir(&root)
                .args(["add", "duplicate.py"])
                .status()?
                .success()
        );
        index.refresh()?;
        p.named_sites(&index, q)?;
        assert!(p.items.is_empty());
        Ok(())
    }
}
