//! Optional materialized bilingual search terms. Build in the same transaction
//! as the source index. No queries, task history or evaluation data are inputs.
use super::{Scores, han, terms};
use crate::dictionary;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::{collections::BTreeSet, sync::LazyLock};

static VERSION: LazyLock<String> =
    LazyLock::new(|| format!("source-gloss-v1-{}", blake3::hash(dictionary::DATA)));

pub(crate) fn enabled() -> bool {
    std::env::var("MEMORA_CODE_EXPANSION").as_deref() == Ok("1")
}

fn gloss(text: &str) -> String {
    let mut tokens = BTreeSet::new();
    for word in terms(text)
        .split_whitespace()
        .filter(|s| s.len() >= 3)
        .take(64)
    {
        for sense in dictionary::senses(word) {
            tokens.extend(
                terms(sense)
                    .split_whitespace()
                    .filter(|w| w.chars().count() >= 2)
                    .map(str::to_owned),
            );
        }
        if tokens.len() >= 128 {
            break;
        }
    }
    tokens.into_iter().collect::<Vec<_>>().join(" ")
}

pub(crate) fn refresh(db: &Connection, project: &str) -> Result<usize> {
    db.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS code_gloss USING fts5(names,context);
         CREATE TABLE IF NOT EXISTS code_gloss_version(project TEXT PRIMARY KEY, version TEXT NOT NULL, dirty INTEGER NOT NULL);
         CREATE TRIGGER IF NOT EXISTS code_gloss_delete AFTER DELETE ON code_symbol BEGIN
            DELETE FROM code_gloss WHERE rowid=old.id;
         END;
         CREATE TRIGGER IF NOT EXISTS code_gloss_dirty AFTER INSERT ON code_symbol BEGIN
            UPDATE code_gloss_version SET dirty=1 WHERE project=new.project AND dirty=0;
         END;"
    )?;
    if ready(db, project)? {
        return Ok(0);
    }
    // Surviving symbols keep their postings unless the generator changed.
    if !db
        .prepare("SELECT 1 FROM code_gloss_version WHERE project=? AND version=?")?
        .exists(params![project, *VERSION])?
    {
        db.execute(
            "DELETE FROM code_gloss WHERE rowid IN (SELECT id FROM code_symbol WHERE project=?)",
            [project],
        )?;
    }
    let mut stmt = db.prepare(
        "SELECT s.id,s.qualified,s.signature,s.calls,
            (SELECT substr(c.body,1,2048) FROM code_chunk c WHERE c.symbol=s.id ORDER BY c.first_line,c.id LIMIT 1)
         FROM code_symbol s WHERE s.project=? AND NOT EXISTS(SELECT 1 FROM code_gloss WHERE rowid=s.id)"
    )?;
    let mut rows = stmt.query([project])?;
    let mut insert = db.prepare("INSERT INTO code_gloss(rowid,names,context) VALUES(?,?,?)")?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        let signature: String = row.get(2)?;
        let calls: String = row.get(3)?;
        let body = row.get::<_, Option<String>>(4)?.unwrap_or_default();
        let context = format!("{signature} {calls} {body}");
        let safe = !memora_storage::sensitive(&name) && !memora_storage::sensitive(&context);
        let (names, context) = if safe {
            (gloss(&name), gloss(&context))
        } else {
            Default::default()
        };
        insert.execute(params![row.get::<_, i64>(0)?, names, context])?;
        count += 1;
    }
    db.execute(
        "INSERT OR REPLACE INTO code_gloss_version VALUES(?,?,0)",
        params![project, *VERSION],
    )?;
    Ok(count)
}

fn ready(db: &Connection, project: &str) -> Result<bool> {
    Ok(db.table_exists(None, "code_gloss_version")?
        && db
            .prepare("SELECT 1 FROM code_gloss_version WHERE project=? AND version=? AND dirty=0")?
            .exists(params![project, *VERSION])?)
}

pub(super) fn recall(db: &Connection, project: &str, q: &str, scores: &mut Scores) -> Result<()> {
    if !q.chars().any(han) || !ready(db, project)? {
        return Ok(());
    }
    let terms = terms(q)
        .split_whitespace()
        .filter(|s| s.chars().all(han) && s.chars().count() == 2)
        .take(64)
        .map(|s| format!("\"{s}\""))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" OR ");
    if terms.is_empty() {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT g.rowid FROM code_gloss g JOIN code_symbol s ON s.id=g.rowid
         WHERE code_gloss MATCH ? AND s.project=? ORDER BY bm25(code_gloss,3,1),g.rowid LIMIT 64",
    )?;
    for (i, id) in stmt
        .query_map(params![terms, project], |r| r.get::<_, i64>(0))?
        .enumerate()
    {
        scores.entry(id?).or_default().gloss = Some(i + 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postings_track_project_revision_and_symbol_lifetime() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_symbol(id INTEGER PRIMARY KEY, project, qualified, signature, calls);
             CREATE TABLE code_chunk(id INTEGER PRIMARY KEY, symbol, first_line, body);
             INSERT INTO code_symbol VALUES(1,'one','sortRecords','',''),(2,'two','other','','');
             INSERT INTO code_chunk VALUES(1,2,1,'// sort a sequence');",
        )?;
        assert!(!ready(&db, "one")?);
        assert_eq!(refresh(&db, "one")?, 1);
        assert_eq!(refresh(&db, "one")?, 0);
        assert_eq!(refresh(&db, "two")?, 1);
        for (project, id) in [("one", 1), ("two", 2)] {
            let mut scores = Scores::new();
            recall(&db, project, "排序", &mut scores)?;
            assert_eq!(scores.len(), 1);
            assert_eq!(scores[&id].gloss, Some(1));
        }
        db.execute_batch(
            "DELETE FROM code_symbol WHERE id=1;
            INSERT INTO code_symbol VALUES(1,'one','other','','');",
        )?;
        assert!(!ready(&db, "one")?);
        assert!(ready(&db, "two")?);
        assert_eq!(refresh(&db, "one")?, 1);
        let mut scores = Scores::new();
        recall(&db, "one", "排序", &mut scores)?;
        assert!(scores.is_empty());
        db.execute(
            "UPDATE code_gloss_version SET version='obsolete' WHERE project='two'",
            [],
        )?;
        assert!(!ready(&db, "two")?);
        assert_eq!(refresh(&db, "two")?, 1);
        Ok(())
    }
}
