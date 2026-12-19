//! Map notebook traceback frames to the checked-out definitions. Installed
//! paths and line numbers can change between the report and this revision.
use super::{CodeIndex, Scores, Verified, related::include, verify};
use anyhow::Result;
use rusqlite::params;
use std::path::Path;

fn frame(line: &str) -> Option<(&str, i64, String)> {
    let (location, call) = line.trim().strip_prefix("File ")?.split_once(", in ")?;
    let (path, line) = location.rsplit_once(':')?;
    let name = call.split_once('(')?.0;
    if !path.ends_with(".py")
        || !path.contains('/')
        || name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'))
    {
        return None;
    }
    let line = line.parse().ok()?;
    if line <= 0 {
        return None;
    }
    Some((path, line, name.replace('.', "::")))
}

impl CodeIndex<'_> {
    pub(super) fn traceback(
        &self,
        task: &str,
        ranked: &mut Vec<(f32, i64)>,
        scores: &mut Scores,
        verified: &mut Verified,
    ) -> Result<()> {
        if !task.contains(", in ") {
            return Ok(());
        }
        let mut lookup = self.db.prepare_cached(
            "SELECT f.id,s.id,f.path,f.digest,s.first_line,s.last_line FROM code_symbol s
             CROSS JOIN code_file f ON f.id=s.file WHERE s.qualified=? AND f.project=? LIMIT 9",
        )?;
        let mut frames = Vec::new();
        for (path, line, name) in task.lines().filter_map(frame).take(12) {
            let mut rows = lookup.query(params![name, self.project])?;
            let mut matches = Vec::new();
            let mut scanned = 0;
            while let Some(row) = rows.next()? {
                scanned += 1;
                let relative = row.get_ref(2)?.as_str()?;
                // A basename is insufficient. Never open the path from the report.
                if !relative.contains('/')
                    || !(path == relative
                        || path
                            .strip_suffix(relative)
                            .is_some_and(|p| p.ends_with('/')))
                {
                    continue;
                }
                let span = row.get::<_, i64>(4)?..=row.get::<_, i64>(5)?;
                matches.push((
                    span.contains(&line),
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    relative.to_owned(),
                    row.get::<_, String>(3)?,
                ));
            }
            if scanned > 8 {
                continue;
            }
            if matches.len() > 1 {
                matches.retain(|m| m.0);
            }
            if matches.len() != 1 {
                continue;
            }
            let (_, file, id, path, hash) = matches.pop().unwrap();
            if !frames.iter().any(|&(f, _)| f == file)
                && verify(verified, Path::new(self.project), &path, hash)?
            {
                frames.push((file, id));
                if frames.len() == 3 {
                    break;
                }
            }
        }
        // One library frame can be incidental. Require independent local files.
        if frames.len() >= 2 {
            for (file, id) in frames.into_iter().rev() {
                include(ranked, scores, 0, file, id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_must_agree_on_path_and_definition_in_two_fresh_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        std::fs::create_dir(root.join("lib"))?;
        for name in ["parse", "read"] {
            let path = format!("lib/{name}.py");
            let src = format!("def {name}(): pass");
            std::fs::write(root.join(&path), &src)?;
            db.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![index.project, path, crate::digest(&src)],
            )?;
            db.execute("INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls) VALUES(last_insert_rowid(),?1,?1,'function',1,1,'','[]')",[name])?;
        }
        let find = |tail: &str| -> Result<Vec<(f32, i64)>> {
            let mut verified = Verified::new(vec!["lib/parse.py".into(), "lib/read.py".into()]);
            let mut ranked = vec![];
            index.traceback(
                &format!("File /opt/lib/parse.py:88, in parse()\nFile {tail}"),
                &mut ranked,
                &mut Scores::new(),
                &mut verified,
            )?;
            Ok(ranked)
        };
        assert!(find("/opt/notlib/read.py:1, in read()")?.is_empty());
        assert!(find("/opt/lib/read.py:1, in parse()")?.is_empty());
        let good = "/opt/lib/read.py:1, in read()";
        assert_eq!(find(good)?, [(0., 1), (0., 2)]);
        std::fs::write(root.join("lib/read.py"), "changed")?;
        assert!(find(good)?.is_empty());
        Ok(())
    }
}
