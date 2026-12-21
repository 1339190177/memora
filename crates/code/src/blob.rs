//! Path-independent parse products. Hash the actual working bytes as a Git
//! blob, never trust the staged object for a modified or filtered file.
use crate::tree::ParsedFile;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, path::Path, sync::OnceLock};

pub(crate) fn version() -> [u8; 32] {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(b"memora-git-blob-v2");
        for src in [
            include_str!("parse.rs"),
            include_str!("parse/behavior.rs"),
            include_str!("parse/value_flow.rs"),
            include_str!("parse/value_flow/projection.rs"),
            include_str!("parse/http.rs"),
            include_str!("parse/types.rs"),
            include_str!("parse/rust_fields.rs"),
            include_str!("parse/rust_assertions.rs"),
            include_str!("parse/shadow.rs"),
            include_str!("parse/facts.rs"),
            include_str!("graph.rs"),
            include_str!("trigram.rs"),
            include_str!("chunk.rs"),
            include_str!("imports.rs"),
            include_str!("lang/mod.rs"),
            include_str!("lang/walk.rs"),
            include_str!("lang/semantic.rs"),
            include_str!("lang/script_fields.rs"),
            include_str!("go.rs"),
            include_str!("lang/go.rs"),
            include_str!("lang/go/fields.rs"),
            include_str!("lang/java.rs"),
            include_str!("lang/jvm.rs"),
            include_str!("lang/jvm/index.rs"),
            include_str!("lang/kotlin.rs"),
            include_str!("lang/c.rs"),
            include_str!("lang/cpp.rs"),
            include_str!("lang/csharp.rs"),
            include_str!("lang/php.rs"),
            include_str!("lang/python.rs"),
            include_str!("lang/qualified.rs"),
            include_str!("lang/shell.rs"),
            include_str!("lang/ruby.rs"),
            include_str!("lang/lua.rs"),
            include_str!("lang/perl.rs"),
            include_str!("lang/swift.rs"),
            include_str!("lang/scala.rs"),
            include_str!("lang/dart.rs"),
            include_str!("lang/dart/libraries.rs"),
            include_str!("lang/zig.rs"),
            include_str!("lang/clojure.rs"),
            include_str!("lang/r.rs"),
            include_str!("lang/objc.rs"),
            include_str!("lang/haskell.rs"),
            include_str!("lang/beam.rs"),
            include_str!("lang/beam/elixir.rs"),
            include_str!("lang/beam/erlang.rs"),
            include_str!("lang/ocaml.rs"),
            include_str!("lang/julia.rs"),
            include_str!("lang/fsharp.rs"),
            include_str!("lang/sql.rs"),
            include_str!("lang/cobol.rs"),
            include_str!("lang/cue.rs"),
            include_str!("lang/graphql.rs"),
            include_str!("lang/groovy.rs"),
            include_str!("lang/proto.rs"),
            include_str!("relations.rs"),
            include_str!("similarity.rs"),
            include_str!("resources.rs"),
            include_str!("resources/hcl.rs"),
            include_str!("resources/yaml_sections.rs"),
            include_str!("../../memory/src/domain.rs"),
        ] {
            h.update(src.as_bytes());
        }
        for package in include_str!("../../../Cargo.lock")
            .split("[[package]]")
            .filter(|p| {
                let trimmed = p.trim_start();
                trimmed.starts_with("name = \"tree-sitter")
                    || trimmed.starts_with("name = \"arborium-cobol\"")
                    || trimmed.starts_with("name = \"rscue-")
                    || trimmed.starts_with("name = \"ts-parser-perl\"")
                    || trimmed.starts_with("name = \"dekobon-tree-sitter-groovy\"")
            })
        {
            h.update(package.as_bytes());
        }
        *h.finalize().as_bytes()
    })
}

#[derive(Hash, Eq, PartialEq)]
pub(crate) struct Key {
    oid: [u8; 20],
    grammar: String,
    digest: String,
}
impl Key {
    pub fn new(path: &str, src: &str, digest: String) -> Self {
        let mut hash = sha1_smol::Sha1::new();
        hash.update(format!("blob {}\0", src.len()).as_bytes());
        hash.update(src.as_bytes());
        let grammar = crate::resources::cache_kind(Path::new(path))
            .map(str::to_owned)
            .or_else(|| {
                crate::lang::Family::shell(Path::new(path))
                    .map(|_| crate::identity::language(path).to_owned())
            })
            .unwrap_or_else(|| {
                let extension = Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match extension.as_str() {
                    "js" | "jsx" | "mjs" | "cjs" => "js".into(),
                    "ts" | "mts" | "cts" => "ts".into(),
                    "kt" | "kts" => "kt".into(),
                    "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => "cpp".into(),
                    "sql" | "ddl" | "dml" => "sql".into(),
                    "cob" | "cbl" | "cpy" | "cobol" => "cobol".into(),
                    "graphql" | "gql" => "graphql".into(),
                    other => other.to_owned(),
                }
            });
        Self {
            oid: hash.digest().bytes(),
            grammar,
            digest,
        }
    }
}
pub(crate) struct Cache(HashMap<Key, i64>);

impl Cache {
    // Only keys cross worker threads. The single transaction owner loads
    // one matched payload at a time and rebuilds path-dependent rows.
    pub fn open(db: &Connection, repository: &[u8; 32]) -> Result<Self> {
        let mut stmt = db.prepare(
            "SELECT oid,grammar,digest,id FROM code_blob WHERE repository=? AND version=?",
        )?;
        let entries = stmt
            .query_map(params![repository, version()], |r| {
                Ok((
                    Key {
                        oid: r.get(0)?,
                        grammar: r.get(1)?,
                        digest: r.get(2)?,
                    },
                    r.get(3)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self(entries))
    }
    pub fn lookup(&self, key: &Key) -> Option<i64> {
        self.0.get(key).copied()
    }

    /// Rebind a changed file when its complete extraction, including source
    /// spans and searchable text, is identical. The refresh transaction owns
    /// both updates so the file digest and blob reference advance together.
    pub fn rebind_equivalent(
        db: &Connection,
        project: &str,
        path: &str,
        blob: i64,
        digest: &str,
    ) -> Result<bool> {
        let file: Option<i64> = db
            .prepare_cached(
                "SELECT f.id FROM code_file f
                 JOIN code_blob_ref r ON r.file=f.id
                 JOIN code_blob old ON old.id=r.blob
                 JOIN code_blob new ON new.id=?3 AND new.repository=old.repository
                   AND new.version=old.version AND new.grammar=old.grammar
                 WHERE f.project=?1 AND f.path=?2 AND f.digest=old.digest
                 AND CASE WHEN json_valid(CAST(old.payload AS TEXT))
                          THEN json_remove(CAST(old.payload AS TEXT),'$.digest')
                             = json_remove(CAST(new.payload AS TEXT),'$.digest')
                          ELSE 0 END",
            )?
            .query_row(params![project, path, blob], |row| row.get(0))
            .optional()?;
        let Some(file) = file else {
            return Ok(false);
        };
        Self::rebind(db, file, blob, digest)?;
        Ok(true)
    }

    pub(super) fn rebind(db: &Connection, file: i64, blob: i64, digest: &str) -> Result<()> {
        db.execute(
            "UPDATE code_file SET digest=? WHERE id=?",
            params![digest, file],
        )?;
        db.execute(
            "UPDATE code_blob_ref SET blob=? WHERE file=?",
            params![blob, file],
        )?;
        Ok(())
    }

    pub fn load(db: &Connection, id: i64) -> Result<ParsedFile> {
        let (digest, payload): (String, Vec<u8>) = db.query_row(
            "SELECT digest,payload FROM code_blob WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let parsed: ParsedFile = serde_json::from_slice(&payload)?;
        ensure!(parsed.digest == digest, "invalid parse cache");
        Ok(parsed)
    }
    pub fn store(
        db: &Connection,
        repository: &[u8; 32],
        key: Key,
        parsed: &ParsedFile,
    ) -> Result<i64> {
        let mut stmt=db.prepare_cached("INSERT OR IGNORE INTO code_blob(repository,version,oid,grammar,digest,payload) VALUES(?,?,?,?,?,?)")?;
        if stmt.execute(params![
            repository,
            version(),
            key.oid,
            key.grammar,
            key.digest,
            serde_json::to_vec(parsed)?
        ])? == 1
        {
            let row = db.last_insert_rowid();
            crate::trigram::store(db, repository, row, parsed)?;
            return Ok(row);
        }
        Ok(db.query_row("SELECT id FROM code_blob WHERE repository=? AND version=? AND oid=? AND grammar=? AND digest=?",params![repository,version(),key.oid,key.grammar,key.digest],|r|r.get(0))?)
    }
}
