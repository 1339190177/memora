//! Project-bound Git working tree index. Indexing is explicit and independent of memory imports.
mod chunk;
mod graph;
mod imports;
mod parse;
mod resolve;
mod search;
use anyhow::{Context as _, Result, ensure};
use rusqlite::{Connection, params};
pub use search::{
    Dependencies, Dependency, Dispatch, Expansion, Hint, Hit, Location, Reference, Results,
};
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
    pub chunks: usize,
    pub linked_calls: usize,
    pub linked_imports: usize,
}
pub struct CodeIndex<'a> {
    db: &'a Connection,
    project: &'a str,
    expand: bool,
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
    format!("v5:{}", blake3::hash(src.as_bytes()).to_hex())
}

impl<'a> CodeIndex<'a> {
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self {
            db,
            project,
            expand: true,
        }
    }
    pub fn with_expansion(mut self, enabled: bool) -> Self {
        self.expand = enabled;
        self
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
        // v5 reparses the current project for receiver and HTTP evidence. Leave other
        // projects intact and require their own refresh before searching.
        for (table, column, ty) in [
            ("code_symbol", "is_test", "INTEGER NOT NULL DEFAULT 0"),
            ("code_call", "inference", "TEXT"),
            ("code_call", "resolution", "TEXT"),
            ("code_call", "confidence", "REAL"),
            (
                "code_call",
                "forwarded",
                "INTEGER REFERENCES code_file ON DELETE SET NULL",
            ),
            (
                "code_call",
                "declared",
                "INTEGER REFERENCES code_file ON DELETE SET NULL",
            ),
        ] {
            if !tx
                .prepare("SELECT 1 FROM pragma_table_info(?) WHERE name=?")?
                .exists([table, column])?
            {
                tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?;
            }
        }
        let mut previous = tx
            .prepare("SELECT path,digest FROM code_file WHERE project=?")?
            .query_map([self.project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        let mut report = Report::default();
        let mut paths = resolve::PathDeps::default();
        for path in files.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(path) = std::str::from_utf8(path) else {
                report.skipped += 1;
                continue;
            };
            let lang = parse::grammar(Path::new(path));
            if lang.is_none() && !Path::new(path).ends_with("Cargo.toml") {
                continue;
            };
            let Some(src) = read(root, path)? else {
                report.skipped += 1;
                continue;
            };
            // Only keep the digest of tracked manifests. Never index the
            // contents in FTS or vectors, or run Cargo on the project.
            if lang.is_none() {
                paths.collect(Path::new(path), &src);
            }
            let hash = digest(&src);
            let old = previous.remove(path);
            if old.as_ref() == Some(&hash) {
                report.reused += 1;
                continue;
            }
            let (symbols, imports) = match lang {
                Some(lang) => parse::extract(lang, &src)?,
                None => Default::default(),
            };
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
            for binding in imports {
                tx.execute("INSERT OR IGNORE INTO code_import(file,local,module,original,line) VALUES(?,?,?,?,?)",
                    params![file,binding.local,binding.module,binding.original,binding.line as i64])?;
            }
            for sym in symbols {
                let snippet = sym
                    .chunks
                    .first()
                    .and_then(|c| c.body.lines().find(|line| !line.trim().is_empty()))
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect::<String>();
                tx.execute("INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test) VALUES(?,?,?,?,?,?,?,?,?)",
                    params![file,sym.name,sym.qualified,sym.kind,sym.start as i64,sym.end as i64,snippet,serde_json::to_string(&sym.calls.iter().map(|c|&c.name).collect::<std::collections::BTreeSet<_>>())?,sym.is_test])?;
                let id = tx.last_insert_rowid();
                if let [(route, tag)] = sym.http.endpoints.as_slice() {
                    tx.execute(
                        "INSERT INTO code_endpoint VALUES(?,?,?)",
                        params![id, route, tag],
                    )?;
                }
                for (name, line, op) in sym.http.requests {
                    tx.execute(
                        "INSERT OR IGNORE INTO code_request VALUES(?,?,?,?)",
                        params![
                            id,
                            name,
                            line as i64,
                            blake3::hash(op.as_bytes()).as_bytes()
                        ],
                    )?;
                }
                for arm in sym.http.branches {
                    tx.execute(
                        "INSERT OR IGNORE INTO code_arm VALUES(?,?,?,?,?,?,?,?,?)",
                        params![
                            id,
                            arm.route,
                            arm.tag,
                            arm.operation,
                            blake3::hash(arm.operation.as_bytes()).as_bytes(),
                            arm.line as i64,
                            arm.site as i64,
                            arm.name,
                            arm.receiver
                        ],
                    )?;
                }
                for site in sym.calls {
                    tx.execute(
                        "INSERT OR IGNORE INTO code_call(caller,name,receiver,line,inference) VALUES(?,?,?,?,?)",
                        params![id, site.name, site.receiver, site.line as i64,site.inference],
                    )?;
                }
                let mut body = String::new();
                if let Some(c) = sym.chunks.first() {
                    body.push_str(&c.prefix);
                }
                for chunk in sym.chunks {
                    body.push(' ');
                    body.push_str(&chunk.body);
                    tx.execute("INSERT INTO code_chunk(symbol,first_line,last_line,body,prefix) VALUES(?,?,?,?,?)",
                    params![id,chunk.first as i64,chunk.last as i64,chunk.body,chunk.prefix])?;
                    tx.execute(
                        "INSERT INTO code_passages(rowid,symbol,path,body) VALUES(?,?,?,?)",
                        params![
                            tx.last_insert_rowid(),
                            search::terms(&sym.qualified),
                            search::terms(path),
                            search::terms(&format!("{} {}", chunk.prefix, chunk.body))
                        ],
                    )?;
                }
                tx.execute(
                    "INSERT INTO code_terms(rowid,symbol,path,body) VALUES(?,?,?,?)",
                    params![
                        id,
                        search::terms(&sym.qualified),
                        search::terms(path),
                        search::terms(&body)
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
        if report.updated > 0 || report.removed > 0 {
            graph::link(&tx, self.project, &paths)?;
        }
        report.linked_imports=tx.query_row(
            "SELECT count(*) FROM code_import i JOIN code_file f ON f.id=i.file WHERE f.project=? AND i.target IS NOT NULL",
            [self.project],|r|r.get::<_,i64>(0))? as usize;
        report.linked_calls=tx.query_row("SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NOT NULL",[self.project],|r|r.get::<_,i64>(0))? as usize;
        report.symbols = tx.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        report.chunks=tx.query_row("SELECT count(*) FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file WHERE f.project=?",[self.project],|r|r.get::<_,i64>(0))? as usize;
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
            let mut stmt=self.db.prepare("SELECT c.id,f.digest,f.path,s.qualified,c.body,c.prefix
                FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
                WHERE f.project=? AND c.model IS NOT ? AND c.id>? ORDER BY c.id LIMIT 8")?;
            let mut batch = Vec::new();
            let mut rows = stmt.query(params![self.project, embedding::MODEL, after])?;
            while let Some(row) = rows.next()? {
                after = row.get(0)?;
                let path: String = row.get(2)?;
                let header: String = row.get(5)?;
                let text = format!(
                    "{} {}\n{}\n{}",
                    path,
                    row.get::<_, String>(3)?,
                    header,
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
                    "UPDATE code_chunk SET vector=?,model=? WHERE id=? AND symbol IN
                    (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path=? AND f.digest=?)",
                    params![v.bytes(), embedding::MODEL, id, self.project, path, hash],
                )?;
            }
            tx.commit()?;
        }
        Ok(count)
    }
}
