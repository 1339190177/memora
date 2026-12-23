//! Issue titles can name the owning type while the reproduction matches a
//! caller. Require an actual definition, not just a mention in a snippet.
use super::{CodeIndex, Scores, Verified, related::include, source::SourcePreference, verify};
use anyhow::Result;
use rusqlite::params;
use std::path::Path;

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
}

impl CodeIndex<'_> {
    pub(super) fn heading_types(
        &self,
        task: &str,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        let Some((heading, _)) = task.trim().split_once('\n') else {
            return Ok(());
        };
        if !(12..=240).contains(&heading.len()) || !heading.contains(char::is_whitespace) {
            return Ok(());
        }
        let title = words(heading)
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        let mut names = Vec::new();
        for name in words(task).filter(|n| {
            (3..=64).contains(&n.len())
                && n.starts_with(|c: char| c.is_ascii_uppercase())
                && n.contains(|c: char| c.is_ascii_lowercase())
        }) {
            if names.contains(&name) {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if title.contains(&lower)
                || title
                    .windows(2)
                    .any(|pair| lower.strip_prefix(&pair[0]) == Some(pair[1].as_str()))
            {
                names.push(name);
                if names.len() == 8 {
                    break;
                }
            }
        }
        if names.is_empty() {
            return Ok(());
        }
        let source = SourcePreference::new(heading);
        let mut stmt = self.db.prepare_cached(
            "SELECT f.id,s.id,f.path,f.digest FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE s.name=?1 AND s.kind IN ('type','interface','class','struct','enum')
             AND f.project=?2 LIMIT 2")?;
        let mut owners = Vec::new();
        for name in names {
            let mut rows = stmt.query(params![name, self.project])?;
            let Some(row) = rows.next()? else { continue };
            let (file, id, path, hash): (i64, i64, String, String) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            if rows.next()?.is_some()
                || !source.preferred(&path, false)
                || !verify(verified, Path::new(self.project), &path, hash)?
            {
                continue;
            }
            let compound = name[1..].contains(|c: char| c.is_ascii_uppercase());
            let owner = heading.contains(&format!("{name}."));
            let strong = compound
                && (owner || heading.contains(&format!("`{name}`")) || !heading.contains(name));
            owners.push((
                file,
                id,
                strong,
                compound || owner || task.contains(&format!("{name}(")),
            ));
        }
        // Keep the existing leader for weaker, single-name evidence.
        for &(file, id, strong, secondary) in owners.iter().rev() {
            let shared = owners.iter().any(|&(f, i, _, _)| f == file && i != id);
            if strong || shared {
                include(ranked, scores, 0, file, id);
            } else if secondary
                && !ranked
                    .iter()
                    .take(5)
                    .any(|&(_, i)| scores[&i].file == Some(file))
            {
                include(ranked, scores, 2, file, id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_needs_unique_visible_types_and_independent_evidence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let text = "class RedBox: pass\nclass Blue: pass";
        std::fs::write(root.join("boxes.py"), text)?;
        db.execute(
            "INSERT INTO code_file(project,path,digest) VALUES(?,'boxes.py',?)",
            params![index.project, crate::digest(text)],
        )?;
        db.execute_batch(
            "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls)
            VALUES(1,'RedBox','RedBox','type',1,1,'','[]'),(1,'Blue','Blue','type',2,2,'','[]')",
        )?;
        let first = |title: &str, visible: bool| -> Result<i64> {
            let mut scores = Scores::new();
            scores.entry(3).or_default().file = Some(2);
            let mut ranked = vec![(1., 3)];
            let mut verified = Verified::new(if visible {
                vec!["boxes.py".into()]
            } else {
                vec![]
            });
            index.heading_types(
                &format!("{title}\nError in RedBox"),
                &mut ranked,
                &mut scores,
                &mut verified,
            )?;
            Ok(ranked[0].1)
        };
        assert_eq!(first("Handle the `RedBox` failure", true)?, 1);
        assert_eq!(first("Handle the red box failure", true)?, 1);
        assert_eq!(first("Handle both RedBox and Blue", true)?, 1);
        assert_eq!(first("Handle the Blue failure", true)?, 3);
        assert_eq!(first("Handle the `RedBox` failure", false)?, 3);
        std::fs::write(root.join("boxes.py"), "changed")?;
        assert_eq!(first("Handle the `RedBox` failure", true)?, 3);
        std::fs::write(root.join("boxes.py"), text)?;
        db.execute("UPDATE code_symbol SET name='RedBox'", [])?;
        assert_eq!(first("Handle the `RedBox` failure", true)?, 3);
        Ok(())
    }
}
