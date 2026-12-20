use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use std::path::Path;

pub struct Document {
    pub id: i64,
    pub text: [String; 3],
}

pub const TABLES: [&str; 2] = ["code_terms", "code_passages"];

pub fn load(db: &Connection, table: &str) -> Result<Vec<Document>> {
    let mut stmt = db.prepare(&format!(
        "SELECT rowid,symbol,path,body FROM {table} ORDER BY rowid"
    ))?;
    let documents = stmt
        .query_map([], |r| {
            Ok(Document {
                id: r.get(0)?,
                text: [r.get(1)?, r.get(2)?, r.get(3)?],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(!documents.is_empty(), "empty corpus");
    Ok(documents)
}

pub fn build(path: &Path, corpora: &[Vec<Document>; 2], content: bool) -> Result<()> {
    let mut db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    let tx = db.transaction()?;
    for (name, rows) in TABLES.iter().zip(corpora) {
        let extra = if content { "" } else { ", content=''" };
        tx.execute_batch(&format!(
            "CREATE VIRTUAL TABLE {name} USING fts5(symbol,path,body, tokenize='porter unicode61'{extra});"
        ))?;
        let mut stmt = tx.prepare(&format!(
            "INSERT INTO {name}(rowid,symbol,path,body) VALUES(?,?,?,?)"
        ))?;
        for doc in rows {
            stmt.execute(params![doc.id, doc.text[0], doc.text[1], doc.text[2]])?;
        }
        tx.execute_batch(&format!("INSERT INTO {name}({name}) VALUES('optimize')"))?;
    }
    tx.commit()?;
    db.close().map_err(|(_, e)| e)?;
    Ok(())
}

pub fn rank(db: &Connection, name: &str, q: &str, limit: usize) -> Result<Vec<i64>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT rowid FROM {name} WHERE {name} MATCH ? ORDER BY bm25({name},8,3,1),rowid LIMIT ?"
    ))?;
    Ok(stmt
        .query_map(params![q, i64::try_from(limit)?], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
