//! Project-bound Git working tree index. Indexing is explicit and independent of memory imports.
mod parse;
mod search;
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, params};
pub use search::{Hint, Hit, Location, Reference, Results};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Component, Path},
    process::Command,
};

#[derive(Serialize, Default)]
pub struct Report {
    pub updated: usize,
    pub reused: usize,
    pub removed: usize,
    pub skipped: usize,
    pub symbols: usize,
    pub embedded: usize,
}
pub struct CodeIndex<'a> {
    db: &'a Connection,
    project: &'a str,
}

fn read(root: &Path, path: &str) -> Result<Option<String>> {
    let rel = Path::new(path);
    ensure!(
        rel.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid relative path"
    );
    let file = root.join(rel);
    let meta = match file.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() > 1_048_576 || file.canonicalize()? != file {
        return Ok(None);
    }
    Ok(String::from_utf8(std::fs::read(file)?)
        .ok()
        .filter(|s| !s.contains('\0')))
}
fn digest(src: &str) -> String {
    blake3::hash(src.as_bytes()).to_hex().to_string()
}

impl<'a> CodeIndex<'a> {
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self { db, project }
    }
    pub fn refresh(&self) -> Result<Report> {
        let root = Path::new(self.project);
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "expected canonical project"
        );
        let files = Command::new("git")
            .args(["ls-files", "--cached", "-z", "--deduplicate", "--", "."])
            .current_dir(root)
            .output()
            .context("git ls-files")?;
        ensure!(
            files.status.success(),
            "code-index requires a Git working tree"
        );
        self.db.execute_batch(include_str!("schema.sql"))?;
        let tx = self.db.unchecked_transaction()?;
        let mut previous = tx
            .prepare("SELECT path,digest FROM code_file WHERE project=?")?
            .query_map([self.project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        let mut report = Report::default();
        for path in files.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(path) = std::str::from_utf8(path) else {
                report.skipped += 1;
                continue;
            };
            let Some(lang) = parse::grammar(Path::new(path)) else {
                continue;
            };
            let Some(src) = read(root, path)? else {
                report.skipped += 1;
                continue;
            };
            let hash = digest(&src);
            let old = previous.remove(path);
            if old.as_ref() == Some(&hash) {
                report.reused += 1;
                continue;
            }
            let symbols = parse::extract(lang, &src)?;
            if old.is_some() {
                tx.execute(
                    "DELETE FROM code_file WHERE project=? AND path=?",
                    params![self.project, path],
                )?;
            }
            tx.execute(
                "INSERT INTO code_file(project,path,digest) VALUES(?,?,?)",
                params![self.project, path, hash],
            )?;
            let file = tx.last_insert_rowid();
            for sym in symbols {
                let snippet = sym.text.chars().take(1100).collect::<String>();
                tx.execute("INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls) VALUES(?,?,?,?,?,?,?,?)",
                    params![file,sym.name,sym.qualified,sym.kind,sym.start as i64,sym.end as i64,snippet,serde_json::to_string(&sym.calls)?])?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO code_terms(rowid,symbol,path,body) VALUES(?,?,?,?)",
                    params![
                        id,
                        search::terms(&sym.qualified),
                        search::terms(path),
                        search::terms(&sym.text)
                    ],
                )?;
            }
            report.updated += 1;
        }
        for path in previous.keys() {
            report.removed += tx.execute(
                "DELETE FROM code_file WHERE project=? AND path=?",
                params![self.project, path],
            )?;
        }
        report.symbols = tx.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        tx.commit()?;
        Ok(report)
    }

    #[cfg(feature = "local-model")]
    pub fn embed(&self) -> Result<usize> {
        use memora_memory::{embedding, models};
        let port = models::Settings::read(self.db)?.embedding;
        let client = embedding::client(90);
        let mut count = 0;
        let mut after = 0i64;
        loop {
            let mut stmt=self.db.prepare("SELECT s.id,f.digest,f.path,s.qualified,s.snippet FROM code_symbol s JOIN code_file f ON f.id=s.file
                WHERE f.project=? AND s.model IS NOT ? AND s.id>? ORDER BY s.id LIMIT 8")?;
            let mut batch = Vec::new();
            let mut rows = stmt.query(params![self.project, embedding::MODEL, after])?;
            while let Some(row) = rows.next()? {
                after = row.get(0)?;
                let path: String = row.get(2)?;
                let text = format!(
                    "{} {}\n{}",
                    path,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?
                );
                if !memora_memory::sensitive(&text) {
                    batch.push((after, row.get::<_, String>(1)?, path, text));
                }
            }
            drop(rows);
            if batch.is_empty() {
                if !stmt.exists(params![self.project, embedding::MODEL, after])? {
                    break;
                }
                continue;
            }
            let texts = batch.iter().map(|b| b.3.as_str()).collect::<Vec<_>>();
            let vectors = embedding::encode(&client, port, &texts)?;
            let tx = self.db.unchecked_transaction()?;
            for ((id, hash, path, _), v) in batch.iter().zip(vectors) {
                count += tx.execute(
                    "UPDATE code_symbol SET vector=?,model=? WHERE id=? AND file IN
                    (SELECT id FROM code_file WHERE project=? AND path=? AND digest=?)",
                    params![v.bytes(), embedding::MODEL, id, self.project, path, hash],
                )?;
            }
            tx.commit()?;
        }
        Ok(count)
    }
}
