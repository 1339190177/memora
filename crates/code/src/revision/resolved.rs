//! Reusable source-local resolved sites. Source link mutations invalidate only
//! their dependent chunks; the exact numeric inventory handles target identity,
//! path and canonical-order changes. Derived relations are emitted separately.
use super::{RelationGroups, RevisionGraph, projection};
use crate::{
    IndexTimer, RevSymbol,
    git::GitRepo,
    revision_cache,
    revision_reuse::{self, ProjectedSource},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
};

pub(super) fn ensure_table(db: &Connection) -> Result<()> {
    let ready: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_graph_resolved')
         AND (SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name GLOB 'resolved_source_*')=9",
        [], |row| row.get(0),
    )?;
    if ready {
        return Ok(());
    }
    // Do not create cache infrastructure in an authoritative refresh or in
    // a read transaction whose snapshot is being used to authenticate a graph.
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_graph_resolved(
           file INTEGER PRIMARY KEY REFERENCES code_file ON DELETE CASCADE,
           version BLOB NOT NULL, inventory BLOB NOT NULL, raw_checksum BLOB NOT NULL,
           payload BLOB NOT NULL, checksum BLOB NOT NULL
         ) WITHOUT ROWID;
         DELETE FROM code_graph_resolved;",
    )?;
    for (table, file, symbol) in [
        ("code_call", "caller", true),
        ("code_rel", "src", true),
        ("code_import", "file", false),
    ] {
        let file_id = |row: &str| {
            if symbol {
                format!("(SELECT file FROM code_symbol WHERE id={row}.{file})")
            } else {
                format!("{row}.{file}")
            }
        };
        let old = file_id("old");
        let new = file_id("new");
        for (event, files) in [
            ("INSERT", new.clone()),
            ("DELETE", old.clone()),
            ("UPDATE", format!("{old},{new}")),
        ] {
            tx.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS resolved_source_{table}_{event} AFTER {event} ON {table}
                 WHEN EXISTS(SELECT 1 FROM code_graph_resolved WHERE file IN ({files})) BEGIN
                   DELETE FROM code_graph_resolved WHERE file IN ({files});
                 END;"
            ))?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn checksum(inventory: &[u8; 32], raw: &[u8; 32], payload: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-resolved-source-v1");
    hash.update(&revision_reuse::version());
    hash.update(inventory);
    hash.update(raw);
    hash.update(payload);
    *hash.finalize().as_bytes()
}

pub(super) fn read(
    db: &Connection,
    source: &ProjectedSource,
    inventory: &[u8; 32],
    raw: &[u8; 32],
) -> Result<Option<Vec<u8>>> {
    let row: Option<(Vec<u8>, [u8; 32])> = db
        .prepare_cached(
            "SELECT payload,checksum FROM code_graph_resolved WHERE file=?1 AND version=?2
         AND inventory=?3 AND raw_checksum=?4 AND length(payload)<=?5",
        )?
        .query_row(
            params![
                source.file,
                revision_reuse::version(),
                inventory,
                raw,
                revision_cache::MAX_STORED_BYTES as i64
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(payload, expected)| {
        (checksum(inventory, raw, &payload) == expected).then_some(payload)
    }))
}

pub(super) fn has(
    db: &Connection,
    source: &ProjectedSource,
    inventory: &[u8; 32],
    raw: &[u8; 32],
) -> Result<bool> {
    Ok(db.prepare_cached("SELECT 1 FROM code_graph_resolved WHERE file=?1 AND version=?2 AND inventory=?3 AND raw_checksum=?4 AND length(payload)<=?5")?
        .exists(params![source.file,revision_reuse::version(),inventory,raw,revision_cache::MAX_STORED_BYTES as i64])?)
}

pub(super) fn store(
    db: &Connection,
    source: &ProjectedSource,
    inventory: &[u8; 32],
    raw: &[u8; 32],
    payload: &[u8],
) -> Result<()> {
    db.prepare_cached(
        "INSERT OR REPLACE INTO code_graph_resolved(file,version,inventory,raw_checksum,payload,checksum)
         VALUES(?1,?2,?3,?4,?5,?6)",
    )?.execute(params![source.file,revision_reuse::version(),inventory,raw,payload,checksum(inventory,raw,payload)])?;
    Ok(())
}

pub(super) struct Endpoints<'a> {
    pub symbols: HashMap<&'a str, usize>,
    pub files: HashMap<&'a str, usize>,
    symbol_files: Vec<usize>,
}
impl<'a> Endpoints<'a> {
    pub(super) fn new(symbols: &'a [RevSymbol], sources: &'a [ProjectedSource]) -> Result<Self> {
        let symbol_ids: HashMap<_, _> = symbols
            .iter()
            .enumerate()
            .map(|(i, symbol)| (symbol.id.as_str(), i))
            .collect();
        ensure!(
            symbol_ids.len() == symbols.len(),
            "ambiguous projected symbol IDs"
        );
        let files: HashMap<_, _> = sources
            .iter()
            .enumerate()
            .map(|(i, s)| (s.path.as_str(), i))
            .collect();
        let symbol_files = symbols
            .iter()
            .map(|symbol| {
                files
                    .get(symbol.path.as_str())
                    .copied()
                    .context("unknown projected symbol file")
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            symbols: symbol_ids,
            files,
            symbol_files,
        })
    }
    pub(super) fn prepare(
        &self,
        mut chunk: RevisionGraph,
    ) -> (RevisionGraph, Option<revision_cache::CacheSegment>) {
        chunk.groups = vec![RelationGroups::build(
            &chunk.relations,
            &self.symbols,
            &self.files,
            &self.symbol_files,
        )];
        revision_cache::encode_chunk(chunk)
    }
    pub(super) fn valid(&self, chunk: &RevisionGraph) -> bool {
        chunk.groups.len() == 1
            && chunk.groups[0].offset == 0
            && chunk.groups[0].valid(chunk.relations.len(), self.symbols.len(), self.files.len())
    }
}

pub(super) fn append(graph: &mut RevisionGraph, mut chunk: RevisionGraph) {
    for group in &mut chunk.groups {
        group.offset += graph.relations.len();
    }
    graph.groups.append(&mut chunk.groups);
    graph.files.append(&mut chunk.files);
    graph.relations.append(&mut chunk.relations);
    graph.unresolved_calls.append(&mut chunk.unresolved_calls);
    graph.externals.append(&mut chunk.externals);
}

/// Boundaries emitted by the exact full parser/linker path. They let legacy
/// certification seed reusable chunks without resolving the same sites twice.
pub(super) struct SourceRange {
    pub path: String,
    pub symbols: Range<usize>,
    pub relations: Range<usize>,
    pub calls: Range<usize>,
    pub externals: BTreeSet<String>,
}

/// Called after the ordinary full graph build. Only seed the optional cache
/// when the independently certified live index still describes this snapshot.
pub(super) fn seed(
    db: &Connection,
    repo: &GitRepo,
    graph: &mut RevisionGraph,
    ranges: Vec<SourceRange>,
) -> Result<()> {
    if ranges.is_empty() {
        return Ok(());
    }
    let mut timer = IndexTimer::start();
    ensure_table(db)?;
    let project = repo.root().to_str().context("invalid project path")?;
    let tx = db.unchecked_transaction()?;
    let Some(sources) =
        revision_reuse::projection_sources(&tx, repo, &graph.files, &graph.manifests)?
    else {
        return Ok(());
    };
    let (symbols, inventory) = revision_reuse::read_projection_symbols(&tx, project)?;
    if symbols != graph.symbols || sources.len() != ranges.len() {
        return Ok(());
    }
    let endpoints = Endpoints::new(&symbols, &sources)?;
    let mut encoded = Vec::with_capacity(sources.len() + 1);
    let mut groups = Vec::with_capacity(sources.len() + 1);
    let mut derived_start = 0;
    for (source, range) in sources.iter().zip(ranges) {
        ensure!(source.path == range.path, "resolved source order mismatch");
        let Some((_, raw)) = projection::read_raw(&tx, source)? else {
            return Ok(());
        };
        derived_start = range.relations.end;
        let chunk = RevisionGraph {
            files: BTreeMap::from([(source.path.clone(), graph.files[&source.path].clone())]),
            symbols: graph.symbols[range.symbols].to_vec(),
            relations: graph.relations[range.relations.clone()].to_vec(),
            unresolved_calls: graph.unresolved_calls[range.calls].to_vec(),
            externals: range.externals,
            ..Default::default()
        };
        let (mut chunk, Some(payload)) = endpoints.prepare(chunk) else {
            return Ok(());
        };
        store(&tx, source, &inventory, &raw, &payload.payload)?;
        chunk.groups[0].offset = range.relations.start;
        groups.append(&mut chunk.groups);
        encoded.push(payload);
    }
    let (mut derived, Some(payload)) = endpoints.prepare(RevisionGraph {
        relations: graph.relations[derived_start..].to_vec(),
        ..Default::default()
    }) else {
        return Ok(());
    };
    derived.groups[0].offset = derived_start;
    groups.append(&mut derived.groups);
    encoded.push(payload);
    tx.commit()?;
    graph.groups = groups;
    graph.cache_segments = encoded;
    timer.lap("revision.resolved.bootstrap", sources.len());
    Ok(())
}
