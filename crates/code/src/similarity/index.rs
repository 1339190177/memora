//! Persistent bucket membership derived from the Sketch BLOB. SQLite maintains
//! these partial expression indexes along with each symbol insert and delete.
use super::{BANDS, ROWS, Sketch};
use crate::IndexTimer;
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeSet, HashMap, HashSet};

const BAND_BYTES: usize = ROWS * size_of::<u64>();
const SKETCH_BYTES: usize = BANDS * BAND_BYTES;
pub(super) type BucketKey = (usize, [u8; BAND_BYTES]);

fn index_name(band: usize) -> String {
    format!("code_lsh_v1_band_{band}")
}

fn expression(band: usize) -> String {
    // SQLite substr() uses one-based offsets for BLOBs.
    format!(
        "substr(similarity_sketch,{},{BAND_BYTES})",
        band * BAND_BYTES + 1
    )
}

pub(super) fn key(sketch: &Sketch, band: usize) -> BucketKey {
    let mut bytes = [0; BAND_BYTES];
    for (chunk, value) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(sketch.0[band]) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    (band, bytes)
}

/// Install after schema migration, or while certifying a legacy index. The
/// index key includes the file ID; bucket queries still restrict project
/// ownership through code_file. Keep the version in the name for future
/// changes to the sketch layout or bucket definition.
pub(crate) fn ensure_indexes(db: &Connection) -> Result<()> {
    let mut timer = IndexTimer::start();
    let mut stmt = db.prepare_cached(
        "SELECT name FROM sqlite_master WHERE type='index' AND name GLOB 'code_lsh_v1_band_*'",
    )?;
    let existing = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    drop(stmt);
    let mut built = 0;
    for band in 0..BANDS {
        let name = index_name(band);
        if !existing.contains(&name) {
            db.execute_batch(&format!(
                "CREATE INDEX IF NOT EXISTS {name} ON code_symbol({},file)
                 WHERE length(similarity_sketch)={SKETCH_BYTES}",
                expression(band)
            ))?;
            built += 1;
        }
    }
    if built != 0 {
        timer.record("relations.clone_lsh_indexes", "build", built, 0);
    }
    Ok(())
}

/// Fetch only one bucket, in the current transaction snapshot. The bounded
/// result suffices to detect saturation even when a bucket has many members.
pub(super) fn members(
    db: &Connection,
    project: &str,
    (band, bytes): BucketKey,
    limit: usize,
) -> Result<Vec<i64>> {
    let name = index_name(band);
    let expr = expression(band);
    // Visit matching bucket keys before testing file ownership. Starting
    // from all project files would turn one bucket lookup into a file scan.
    let sql = format!(
        "SELECT s.id FROM code_symbol s INDEXED BY {name}
         CROSS JOIN code_file f ON f.id=s.file
         WHERE {expr}=?1 AND length(similarity_sketch)={SKETCH_BYTES}
           AND f.project=?2 LIMIT ?3"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    let members = stmt
        .query_map(params![bytes.as_slice(), project, limit as i64], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(members)
}

pub(super) fn read_sketches(
    db: &Connection,
    project: &str,
    ids: &BTreeSet<i64>,
) -> Result<HashMap<i64, Sketch>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut stmt = db.prepare_cached(
        "SELECT s.id,s.similarity_sketch FROM code_symbol s CROSS JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND s.id IN (SELECT value FROM json_each(?2))
           AND s.similarity_sketch IS NOT NULL",
    )?;
    let mut rows = stmt.query(params![project, serde_json::to_string(ids)?])?;
    let mut sketches = HashMap::new();
    while let Some(row) = rows.next()? {
        if let Some(sketch) = Sketch::decode(row.get_ref(1)?.as_blob()?) {
            sketches.insert(row.get(0)?, sketch);
        }
    }
    Ok(sketches)
}

/// A certificate without a candidate count needs a one-time full count.
/// Normal trusted refreshes receive the count directly from their linker.
pub(crate) fn count_project(db: &Connection, project: &str) -> Result<usize> {
    let mut stmt = db.prepare(
        "SELECT s.similarity_sketch FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND s.similarity_sketch IS NOT NULL ORDER BY s.stable_id",
    )?;
    let mut rows = stmt.query([project])?;
    let mut sketches = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(sketch) = Sketch::decode(row.get_ref(0)?.as_blob()?) {
            sketches.push(sketch);
        }
    }
    Ok(super::candidate_pairs(&sketches).len())
}
