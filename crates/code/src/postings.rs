//! Share the immutable FTS documents, never another checkout's graph or
//! visibility. A new projection gets a larger SQLite rowid than its donor.
//! Thus a document id cannot be recycled while any projection still uses it.
use super::{CodeIndex, tree::ParsedFile};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn migrate(db: &Connection) -> Result<()> {
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'")?
        .exists([])?
    {
        db.execute_batch("
            ALTER TABLE code_symbol ADD COLUMN fts INTEGER;
            ALTER TABLE code_chunk ADD COLUMN fts INTEGER;
            CREATE INDEX code_definition_users ON code_symbol(coalesce(fts,id));
            CREATE INDEX code_passage_users ON code_chunk(coalesce(fts,id));
            DROP TRIGGER IF EXISTS code_terms_remove;
            DROP TRIGGER IF EXISTS drop_code_name;
            DROP TRIGGER IF EXISTS remove_passage;
            CREATE TRIGGER code_terms_remove AFTER DELETE ON code_symbol
            WHEN NOT EXISTS(SELECT 1 FROM code_symbol WHERE coalesce(fts,id)=coalesce(old.fts,old.id))
            BEGIN
                DELETE FROM code_terms WHERE rowid=coalesce(old.fts,old.id);
                DELETE FROM code_names3 WHERE rowid=coalesce(old.fts,old.id);
            END;
            CREATE TRIGGER remove_passage AFTER DELETE ON code_chunk
            WHEN NOT EXISTS(SELECT 1 FROM code_chunk WHERE coalesce(fts,id)=coalesce(old.fts,old.id))
            BEGIN
                DELETE FROM code_passages WHERE rowid=coalesce(old.fts,old.id);
            END;
        ")?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Documents {
    pub symbols: std::vec::IntoIter<i64>,
    pub chunks: std::vec::IntoIter<i64>,
}

impl CodeIndex<'_> {
    // Use =+fts_table.rowid on the other side of these expressions. Unary
    // plus strips the implicit integer affinity, letting SQLite seek the
    // coalesce expression index once per FTS hit instead of scanning it.
    // An existing index can still be queried read-only before its first refresh.
    pub(super) fn fts_keys(&self) -> Result<(&'static str, &'static str)> {
        if self
            .db
            .prepare_cached("SELECT 1 FROM sqlite_master WHERE name='code_definition_users'")?
            .exists([])?
        {
            Ok(("coalesce(s.fts,s.id)", "coalesce(c.fts,c.id)"))
        } else {
            Ok(("s.id", "c.id"))
        }
    }

    pub(super) fn documents(
        &self,
        blob: i64,
        path: &str,
        parsed: &ParsedFile,
    ) -> Result<Documents> {
        // Blob identity includes repository, grammar, working bytes and parser
        // version. A rename still needs new documents for the path tokens.
        let Some(file) = self
            .db
            .prepare_cached(
                "SELECT f.id FROM code_blob_ref r JOIN code_file f ON f.id=r.file
             WHERE r.blob=? AND f.path=? AND f.project<>? LIMIT 1",
            )?
            .query_row(params![blob, path, self.project], |r| r.get::<_, i64>(0))
            .optional()?
        else {
            return Ok(Documents::default());
        };
        // Both insertion loops follow deterministic parser order. Do not use
        // line numbers as keys: nested definitions can share the same span.
        let ids = |sql| -> Result<Vec<i64>> {
            Ok(self
                .db
                .prepare_cached(sql)?
                .query_map([file], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let symbols = ids("SELECT coalesce(fts,id) FROM code_symbol WHERE file=? ORDER BY id")?;
        let chunks = ids(
            "SELECT coalesce(c.fts,c.id) FROM code_symbol s JOIN code_chunk c
            ON c.symbol=s.id WHERE s.file=? ORDER BY s.id,c.id",
        )?;
        ensure!(
            symbols.len() == parsed.symbols.len()
                && chunks.len() == parsed.symbols.iter().map(|s| s.chunks.len()).sum::<usize>(),
            "inconsistent shared code documents"
        );
        Ok(Documents {
            symbols: symbols.into_iter(),
            chunks: chunks.into_iter(),
        })
    }
}
