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
    // Project-scoped lookups keep a shared document from fanning out to every
    // worktree before the current checkout is applied. Search stays readable
    // on a legacy database until this refresh backfills the new columns.
    if db
        .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'")?
        .exists([])?
    {
        if !db
            .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='project'")?
            .exists([])?
        {
            db.execute_batch(
                "
                ALTER TABLE code_symbol ADD COLUMN project TEXT;
                ALTER TABLE code_chunk ADD COLUMN project TEXT;
            ",
            )?;
        }
        db.execute_batch(
            "
            UPDATE code_symbol SET project=(
                SELECT project FROM code_file WHERE id=code_symbol.file)
            WHERE project IS NULL;
            UPDATE code_chunk SET project=(
                SELECT f.project FROM code_symbol s JOIN code_file f ON f.id=s.file
                WHERE s.id=code_chunk.symbol)
            WHERE project IS NULL;
            CREATE INDEX IF NOT EXISTS code_definition_scope
                ON code_symbol(project, coalesce(fts,id));
            CREATE INDEX IF NOT EXISTS code_passage_scope
                ON code_chunk(project, coalesce(fts,id));
            DROP INDEX IF EXISTS code_symbol_project;
            DROP INDEX IF EXISTS code_chunk_project;
            CREATE INDEX IF NOT EXISTS code_symbol_foreign
                ON code_symbol(project) WHERE fts IS NOT NULL;
            CREATE INDEX IF NOT EXISTS code_chunk_foreign
                ON code_chunk(project) WHERE fts IS NOT NULL;
        ",
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    /// Current project owns every definition and passage document.
    Local,
    /// Shared documents, filtered by the denormalized project column.
    Scoped,
    /// Legacy mapping used until the next refresh installs project columns.
    Mapped,
}

impl Lookup {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Scoped => "scoped",
            Self::Mapped => "mapped",
        }
    }
}

#[derive(Default)]
pub(super) struct Documents {
    pub symbols: std::vec::IntoIter<i64>,
    pub chunks: std::vec::IntoIter<i64>,
}

impl CodeIndex<'_> {
    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT 1 FROM pragma_table_info(?1) WHERE name=?2")?
            .exists(params![table, column])?)
    }

    fn owns_documents(&self) -> Result<bool> {
        if self.has_column("code_symbol", "project")? {
            let foreign_symbols = self
                .db
                .prepare_cached(
                    "SELECT 1 FROM code_symbol WHERE project=? AND fts IS NOT NULL LIMIT 1",
                )?
                .exists([self.project])?;
            let foreign_chunks = self
                .db
                .prepare_cached(
                    "SELECT 1 FROM code_chunk WHERE project=? AND fts IS NOT NULL LIMIT 1",
                )?
                .exists([self.project])?;
            return Ok(!foreign_symbols && !foreign_chunks);
        }
        if !self.has_column("code_symbol", "fts")? {
            return Ok(true);
        }
        let foreign_symbols = self
            .db
            .prepare_cached(
                "SELECT 1 FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND s.fts IS NOT NULL LIMIT 1",
            )?
            .exists([self.project])?;
        let foreign_chunks = self
            .db
            .prepare_cached(
                "SELECT 1 FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
                 JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND c.fts IS NOT NULL LIMIT 1",
            )?
            .exists([self.project])?;
        Ok(!foreign_symbols && !foreign_chunks)
    }

    // Direct rowid lookup is used only after proving every current-project
    // symbol and chunk still owns its document. Deleting the donor tree leaves
    // the remaining checkout holding foreign fts pointers, so that case stays
    // on the mapped or scoped path.
    pub(super) fn document_lookup(&self) -> Result<Lookup> {
        if self.owns_documents()? {
            Ok(Lookup::Local)
        } else if self.has_column("code_symbol", "project")?
            && self.has_column("code_chunk", "project")?
        {
            Ok(Lookup::Scoped)
        } else {
            Ok(Lookup::Mapped)
        }
    }

    pub(super) fn definition_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON s.id=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
            Lookup::Scoped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s
                 ON s.project=? AND coalesce(s.fts,s.id)=+code_terms.rowid
                 WHERE code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
            Lookup::Mapped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
        }
    }

    pub(super) fn passage_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c ON c.id=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
            Lookup::Scoped => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c
                 ON c.project=? AND coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 WHERE code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
            Lookup::Mapped => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c ON coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
        }
    }

    pub(super) fn name_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s ON s.id=+g.rowid
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 AND f.project=?3 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
            Lookup::Scoped => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s
                 ON s.project=?3 AND coalesce(s.fts,s.id)=+g.rowid
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
            Lookup::Mapped => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=+g.rowid
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 AND f.project=?3 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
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

    // Let FTS5 score all matches with one cursor. Reopening MATCH per
    // candidate repeats phrase statistics for every row, even with LIMIT.
    pub(super) fn definition_ids(&self, lookup: Lookup, query: &str) -> Result<Vec<i64>> {
        #[cfg(feature = "lexical-bench")]
        if let Some(engine) = self.lexical_bench {
            let mut timer = crate::IndexTimer::start();
            let ids = engine.rank(false, query, 150)?;
            timer.lap("lexical.definition", ids.len());
            let mut stmt = self.db.prepare_cached(
                "SELECT s.id FROM json_each(?1) j CROSS JOIN code_symbol s ON s.id=j.value
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2 ORDER BY j.key",
            )?;
            let checked = stmt
                .query_map(params![serde_json::to_string(&ids)?, self.project], |r| {
                    r.get(0)
                })?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            ensure!(checked == ids, "definition snapshot mismatch");
            timer.lap("sqlite.definitions", checked.len());
            return Ok(checked);
        }
        let mut stmt = self.db.prepare_cached(self.definition_sql(lookup))?;
        Ok(stmt
            .query_map(params![self.project, query], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn passage_rows(
        &self,
        lookup: Lookup,
        query: &str,
        with_body: bool,
    ) -> Result<Vec<PassageRow>> {
        #[cfg(feature = "lexical-bench")]
        if let Some(engine) = self.lexical_bench {
            let mut timer = crate::IndexTimer::start();
            let ids = engine.rank(true, query, 600)?;
            timer.lap("lexical.passage", ids.len());
            let mut stmt = self.db.prepare_cached(
                "SELECT c.symbol,c.id,CASE WHEN ?3 THEN c.body END
                 FROM json_each(?1) j CROSS JOIN code_chunk c ON c.id=j.value
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?2 ORDER BY j.key",
            )?;
            let rows = stmt
                .query_map(
                    params![serde_json::to_string(&ids)?, self.project, with_body],
                    |r| {
                        Ok(PassageRow {
                            symbol: r.get(0)?,
                            chunk: r.get(1)?,
                            body: r.get(2)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(
                rows.iter().map(|r| r.chunk).eq(ids),
                "passage snapshot mismatch"
            );
            timer.lap("sqlite.passages", rows.len());
            return Ok(rows);
        }
        let sql = self.passage_sql(lookup);
        let light;
        let sql = if with_body {
            sql
        } else {
            light = sql.replacen("c.id,c.body FROM", "c.id,NULL FROM", 1);
            light.as_str()
        };
        let mut stmt = self.db.prepare_cached(sql)?;
        let mut rows = stmt.query(params![self.project, query])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(PassageRow {
                symbol: row.get(0)?,
                chunk: row.get(1)?,
                body: row.get(2)?,
            });
        }
        Ok(out)
    }
}

pub(super) struct PassageRow {
    pub symbol: i64,
    pub chunk: i64,
    pub body: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_terms_rank_once_without_writing_to_the_connection() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        migrate(&db)?;
        // Each individual bucket is rare, but their union covers half the
        // corpus. Include a more relevant hit in a different project.
        db.execute_batch(
            "INSERT INTO code_file VALUES(1,'main','src.rs','a'),(2,'other','src.rs','b');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<10000)
             INSERT INTO code_symbol(id,file,project,name,qualified,kind,first_line,last_line,snippet,calls)
             SELECT i,1,'main','item','item','function',i,i,'common bucket'||(i%20),'[]' FROM ids;
             INSERT INTO code_symbol(id,file,project,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(10001,2,'other','special','special','function',1,1,'common bucket0 bucket1','[]');
             INSERT INTO code_chunk(id,project,symbol,first_line,last_line,body,prefix)
             SELECT id,project,id,first_line,last_line,snippet,'' FROM code_symbol;
             INSERT INTO code_terms(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;
             INSERT INTO code_passages(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;
             -- Existing databases may still contain the vocabulary views
             -- created by older builds. Reads must not need a temp table.
             CREATE VIRTUAL TABLE code_terms_df USING fts5vocab(code_terms,'row');
             CREATE VIRTUAL TABLE code_passages_df USING fts5vocab(code_passages,'row');
             PRAGMA query_only=ON;",
        )?;
        let index = CodeIndex::new(&db, "main");
        let query = (0..10)
            .map(|i| format!("\"bucket{i}\""))
            .chain(std::iter::once("\"common\"".to_owned()))
            .collect::<Vec<_>>()
            .join(" OR ");
        // All matching buckets have the same document frequency except
        // the two also used in the other project.
        let expected = (1..=10000)
            .filter(|id| (2..10).contains(&(id % 20)))
            .take(600)
            .collect::<Vec<i64>>();
        for lookup in [Lookup::Local, Lookup::Scoped, Lookup::Mapped] {
            assert_eq!(index.definition_ids(lookup, &query)?, expected[..150]);
            for with_body in [false, true] {
                let rows = index.passage_rows(lookup, &query, with_body)?;
                assert_eq!(rows.len(), expected.len());
                for (row, &id) in rows.iter().zip(&expected) {
                    assert_eq!((row.symbol, row.chunk), (id, id));
                    assert_eq!(
                        row.body,
                        with_body.then(|| format!("common bucket{}", id % 20))
                    );
                }
            }
        }
        Ok(())
    }
}
