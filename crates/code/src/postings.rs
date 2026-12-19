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
}
