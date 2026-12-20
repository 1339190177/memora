//! Shared aligned Tantivy scorer for the standalone benchmark and opt-in runtime.
pub mod aligned;
pub mod block;
mod reader;
mod store;
pub mod tokenize;
pub use reader::Cache;
pub use store::{Refresh, refresh};

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use rusqlite::Connection;

    fn parity(db: &Connection, cache: &Cache) -> Result<()> {
        for (kind, table) in ["code_terms", "code_passages"].iter().enumerate() {
            let mut sql = db.prepare(&format!(
                "SELECT rowid,bm25({table},8,3,1) FROM {table} WHERE {table} MATCH ? ORDER BY 2,1 LIMIT ?"
            ))?;
            for q in [
                "\"中文\" OR \"runs\" OR \"running\" OR \"café\"",
                "\"common\"",
                "\"absent\"",
                "\"changed\" OR \"common\" OR \"rare\"",
            ] {
                for k in [1, 150, 600, 2000] {
                    let expected = sql
                        .query_map((q, k as i64), |r| {
                            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?.to_bits()))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let actual = cache.rank(db, kind == 1, q, k)?.expect("accelerated query");
                    assert_eq!(
                        actual
                            .into_iter()
                            .map(|(id, score)| (id, score.to_bits()))
                            .collect::<Vec<_>>(),
                        expected
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn incremental_postings_match_fts5_across_shards_and_reused_rowids() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let cache = Cache::default();
        db.execute_batch("
            CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,fts INTEGER);
            CREATE TABLE code_chunk(id INTEGER PRIMARY KEY,fts INTEGER);
            CREATE VIRTUAL TABLE code_terms USING fts5(symbol,path,body,tokenize='porter unicode61');
            CREATE VIRTUAL TABLE code_passages USING fts5(symbol,path,body,tokenize='porter unicode61');
            WITH RECURSIVE ids(i) AS (VALUES(3700) UNION ALL SELECT i+1 FROM ids WHERE i<4600)
            INSERT INTO code_symbol SELECT i,NULL FROM ids;
            INSERT INTO code_chunk SELECT * FROM code_symbol;
            INSERT INTO code_terms(rowid,symbol,path,body)
              SELECT id,CASE WHEN id%5=0 THEN 'rare running' ELSE 'common' END,
                'common café',CASE WHEN id%3=0 THEN '中文 runs running' ELSE 'word' END FROM code_symbol;
            INSERT INTO code_passages(rowid,symbol,path,body) SELECT rowid,body,symbol,path FROM code_terms;
        ")?;
        let tx = db.transaction()?;
        assert!(cache.rank(&tx, false, "\"runs\"", 12)?.is_none());
        assert_eq!(refresh(&tx)?.shards, 4);
        assert_eq!(refresh(&tx)?.shards, 0);
        for q in ["\"two words\"", "body:\"common\"", "\"a\" AND \"b\""] {
            assert!(cache.rank(&tx, true, q, 12)?.is_none());
        }
        parity(&tx, &cache)?;
        tx.commit()?;

        // An older writer invalidates but cannot publish new postings.
        db.execute_batch(
            "
            BEGIN;
            DELETE FROM code_symbol WHERE id=4096;
            DELETE FROM code_terms WHERE rowid=4096;
            INSERT INTO code_symbol VALUES(4096,NULL);
            INSERT INTO code_terms(rowid,symbol,path,body) VALUES(4096,'changed','src','common');
            COMMIT;
        ",
        )?;
        let tx = db.transaction()?;
        assert!(cache.rank(&tx, false, "\"common\"", 12)?.is_none());
        assert_eq!(refresh(&tx)?.shards, 1);
        parity(&tx, &cache)?;
        tx.commit()?;

        // A deletion before the boundary shifts every later document ordinal.
        // Access just one term, then change only the other corpus. A pending
        // lazy term must not apply the wrong generation's patch.
        let tx = db.transaction()?;
        tx.execute_batch(
            "DELETE FROM code_symbol WHERE id=3700;
                          DELETE FROM code_terms WHERE rowid=3700;",
        )?;
        assert_eq!(refresh(&tx)?.shards, 1);
        assert!(cache.rank(&tx, false, "\"common\"", 10)?.is_some());
        tx.commit()?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "DELETE FROM code_chunk WHERE id=4000;
                          DELETE FROM code_passages WHERE rowid=4000;",
        )?;
        refresh(&tx)?;
        parity(&tx, &cache)?;
        tx.commit()?;

        // Miss two commits and force a reload, including a newly matching row.
        for id in [3701, 4097] {
            let tx = db.transaction()?;
            tx.execute("UPDATE code_symbol SET fts=NULL WHERE id=?", [id])?;
            tx.execute(
                "UPDATE code_terms SET body='rare changed' WHERE rowid=?",
                [id],
            )?;
            refresh(&tx)?;
            tx.commit()?;
        }
        let tx = db.transaction()?;
        parity(&tx, &cache)?;
        tx.execute_batch("DELETE FROM code_chunk; DELETE FROM code_passages;")?;
        assert_eq!(refresh(&tx)?.shards, 2);
        parity(&tx, &cache)?;
        tx.rollback()?;
        let tx = db.transaction()?;
        parity(&tx, &cache)?;
        Ok(())
    }
}
