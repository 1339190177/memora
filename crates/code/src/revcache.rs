//! Content-addressed parse cache for revision `commit` / `diff` queries.
//! Keys are `(parser_version, lang, blob_sha256)` so identical blobs reuse
//! symbols, imports, calls and structural hashes across CLI invocations.
use crate::{blob, parse};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: i64 = 8192;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CachedParse {
    pub symbols: Vec<parse::Symbol>,
    pub imports: Vec<crate::imports::Import>,
    #[serde(default)]
    pub impls: Vec<parse::TraitImpl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

pub(crate) fn parser_version() -> [u8; 32] {
    blob::version()
}

pub(crate) fn digest(src: &str) -> String {
    blake3::hash(src.as_bytes()).to_hex().to_string()
}

pub(crate) fn ensure(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_rev_parse(
            parser_version BLOB NOT NULL,
            lang TEXT NOT NULL,
            blob_sha256 TEXT NOT NULL,
            payload BLOB NOT NULL,
            used_at INTEGER NOT NULL,
            PRIMARY KEY(parser_version, lang, blob_sha256));
         CREATE INDEX IF NOT EXISTS code_rev_parse_used ON code_rev_parse(used_at);",
    )?;
    Ok(())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub(crate) fn load(db: &Connection, lang: &str, blob_sha256: &str) -> Result<Option<CachedParse>> {
    let mut stmt = db.prepare_cached(
        "SELECT payload FROM code_rev_parse
         WHERE parser_version=? AND lang=? AND blob_sha256=?",
    )?;
    let payload = stmt.query_row(params![parser_version(), lang, blob_sha256], |row| {
        row.get::<_, Vec<u8>>(0)
    });
    match payload {
        Ok(bytes) => {
            let parsed = serde_json::from_slice(&bytes)?;
            Ok(Some(parsed))
        }
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn store(
    db: &Connection,
    lang: &str,
    blob_sha256: &str,
    parsed: &parse::Extracted,
) -> Result<()> {
    #[derive(Serialize)]
    struct BorrowedParse<'a> {
        symbols: &'a [parse::Symbol],
        imports: &'a [crate::imports::Import],
        impls: &'a [parse::TraitImpl],
        #[serde(skip_serializing_if = "Option::is_none")]
        package: Option<&'a str>,
    }
    let payload = BorrowedParse {
        symbols: &parsed.symbols,
        imports: &parsed.imports,
        impls: &parsed.impls,
        package: parsed.package.as_deref(),
    };
    db.prepare_cached(
        "INSERT OR REPLACE INTO code_rev_parse(parser_version,lang,blob_sha256,payload,used_at)
         VALUES(?,?,?,?,?)",
    )?
    .execute(params![
        parser_version(),
        lang,
        blob_sha256,
        serde_json::to_vec(&payload)?,
        now()
    ])?;
    Ok(())
}

pub(crate) fn prune(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM code_rev_parse WHERE parser_version != ?",
        params![parser_version()],
    )?;
    let count: i64 = db.query_row("SELECT count(*) FROM code_rev_parse", [], |row| row.get(0))?;
    if count > MAX_ENTRIES {
        db.execute(
            "DELETE FROM code_rev_parse WHERE rowid IN (
                SELECT rowid FROM code_rev_parse ORDER BY used_at ASC, blob_sha256 ASC LIMIT ?
            )",
            params![count - MAX_ENTRIES],
        )?;
    }
    Ok(())
}

pub(crate) fn entries(db: &Connection) -> Result<i64> {
    ensure(db)?;
    Ok(db.query_row("SELECT count(*) FROM code_rev_parse", [], |row| row.get(0))?)
}
