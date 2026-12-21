//! Reuse the graph for edits that preserve the file's symbol and binding order.
use crate::tree::ParsedFile;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

pub(super) enum Edit {
    Keep,
    Replace(i64),
}

pub(super) struct Plan {
    pub file: i64,
    pub edits: Vec<Edit>,
}

impl Plan {
    pub(super) fn load(
        db: &Connection,
        project: &str,
        path: &str,
        blob: i64,
        next: &ParsedFile,
        assigned: &[String],
    ) -> Result<Option<Self>> {
        let Some((file, payload)) = db
            .prepare_cached(
                "SELECT f.id,old.payload FROM code_file f
                 JOIN code_blob_ref r ON r.file=f.id
                 JOIN code_blob old ON old.id=r.blob
                 JOIN code_blob new ON new.id=?3 AND new.repository=old.repository
                   AND new.version=old.version AND new.grammar=old.grammar
                 WHERE f.project=?1 AND f.path=?2 AND f.digest=old.digest",
            )?
            .query_row(params![project, path, blob], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .optional()?
        else {
            return Ok(None);
        };
        let Ok(old) = serde_json::from_slice::<ParsedFile>(&payload) else {
            return Ok(None);
        };
        if old.imports != next.imports
            || old.impls != next.impls
            || old.package != next.package
            || old.symbols.len() != next.symbols.len()
        {
            return Ok(None);
        }
        let mut stmt =
            db.prepare_cached("SELECT id,stable_id FROM code_symbol WHERE file=? ORDER BY id")?;
        let rows = stmt
            .query_map([file], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Preserve row order for consumers such as the shared FTS projection.
        // Rebuild the file when a declaration is added, removed or reordered.
        if rows.len() != assigned.len() || rows.iter().map(|(_, key)| key).ne(assigned) {
            return Ok(None);
        }
        let mut shared_doc = db.prepare_cached(
            "SELECT 1 FROM code_symbol WHERE coalesce(fts,id)=?1 AND id<>?1 LIMIT 1",
        )?;
        let mut edits = Vec::with_capacity(rows.len());
        for (((id, _), old), next) in rows.into_iter().zip(old.symbols).zip(&next.symbols) {
            if old == *next {
                edits.push(Edit::Keep);
            } else {
                // An unchanged checkout can still use FTS documents owned by
                // this symbol. A fresh rowid keeps the old documents immutable.
                if shared_doc.exists([id])? {
                    return Ok(None);
                }
                edits.push(Edit::Replace(id));
            }
        }
        Ok(Some(Self { file, edits }))
    }
}
