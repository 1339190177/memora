//! File-bound raw graph facts for a certified Code Graph. The parser payload
//! still owns the full index facts; this cache retains the exact ordered
//! revision sites, including duplicates discarded by the live SQL linker.
use super::{ResolvedLinks, RevisionGraph, keep_relation};
use crate::{
    IndexTimer,
    imports::Import,
    parse::Symbol,
    revision_cache,
    revision_reuse::{self, ProjectedSource},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;

/// Optional cache. A file deletion collects its projection. Binding the
/// content digest and source fragment as well as the file ID prevents reuse
/// after a rebind, an old writer, or SQLite row-ID recycling.
pub(crate) fn ensure_table(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_graph_projection(
            file INTEGER PRIMARY KEY REFERENCES code_file ON DELETE CASCADE,
            version BLOB NOT NULL, digest TEXT NOT NULL, fragment BLOB NOT NULL,
            payload BLOB NOT NULL, checksum BLOB NOT NULL
        ) WITHOUT ROWID",
    )?;
    Ok(())
}

/// Only maintain projections for projects that have requested a resolved
/// graph. Index-only users need not pay the extra storage or refresh cost.
pub(crate) fn is_active(db: &Connection, project: &str) -> Result<bool> {
    if !db
        .prepare_cached(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_graph_projection'",
        )?
        .exists([])?
    {
        return Ok(false);
    }
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM code_file f JOIN code_graph_projection p ON p.file=f.id
         WHERE f.project=? LIMIT 1",
        )?
        .exists([project])?)
}

fn checksum(version: &[u8; 32], digest: &str, fragment: &[u8; 32], payload: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-certified-source-projection-v1");
    hash.update(version);
    hash.update(fragment);
    hash.update(&(digest.len() as u64).to_le_bytes());
    hash.update(digest.as_bytes());
    hash.update(payload);
    *hash.finalize().as_bytes()
}

pub(crate) struct PreparedSource {
    digest: String,
    fragment: [u8; 32],
    payload: Vec<u8>,
}

impl PreparedSource {
    pub(crate) fn build(
        path: &str,
        digest: &str,
        fragment: [u8; 32],
        symbols: &[Symbol],
        imports: &[Import],
    ) -> Result<Option<Self>> {
        let mut graph = RevisionGraph::default();
        // Share the normal raw graph builder. In particular, import and
        // relation site order and parser-generated external facts must match.
        graph.record_source_symbols(path, symbols);
        RevisionGraph::raw_relations(path, symbols, imports, &mut graph.externals, |relation| {
            graph.relations.push(relation)
        });
        Ok(revision_cache::encode_source(graph)?.map(|payload| Self {
            digest: digest.to_owned(),
            fragment,
            payload,
        }))
    }

    /// Recheck the current source binding in the cache transaction. If an
    /// index writer has replaced it since preparation, this is a no-op.
    fn store(self, db: &Connection, project: &str, path: &str) -> Result<()> {
        let version = revision_reuse::version();
        let checksum = checksum(&version, &self.digest, &self.fragment, &self.payload);
        db.prepare_cached(
            "INSERT OR REPLACE INTO code_graph_projection(file,version,digest,fragment,payload,checksum)
             SELECT id,?1,?2,?3,?4,?5 FROM code_file WHERE project=?6 AND path=?7 AND digest=?2",
        )?
        .execute(params![
            version,
            self.digest,
            self.fragment,
            self.payload,
            checksum,
            project,
            path
        ])?;
        Ok(())
    }
}

/// Retain compressed updates until the index commits. Bound the optional
/// write buffer for large refreshes; missing entries are repaired on demand.
#[derive(Default)]
pub(crate) struct Updates {
    sources: Vec<(String, PreparedSource)>,
    bytes: usize,
}

impl Updates {
    pub(crate) fn push(&mut self, path: &str, source: PreparedSource) {
        let bytes = self.bytes + source.payload.len();
        if bytes <= 32 * 1024 * 1024 {
            self.bytes = bytes;
            self.sources.push((path.to_owned(), source));
        }
    }

    pub(crate) fn store(self, db: &Connection, project: &str) -> Result<()> {
        if self.sources.is_empty() {
            return Ok(());
        }
        let tx = db.unchecked_transaction()?;
        for (path, source) in self.sources {
            source.store(&tx, project, &path)?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// Legacy certification and repair have already extracted the actual Git
/// sources. Bootstrap the projection in a separate cache transaction without
/// parsing the sources again or risking the committed certificate.
pub(crate) fn store_graph(
    db: &Connection,
    project: &str,
    graph: &RevisionGraph,
    fragments: &BTreeMap<String, [u8; 32]>,
) -> Result<()> {
    let mut timer = IndexTimer::start();
    let tx = db.unchecked_transaction()?;
    ensure_table(&tx)?;
    let mut stored = 0;
    for (path, unit) in &graph.parsed {
        let Some(&fragment) = fragments.get(path) else {
            continue;
        };
        let Some(digest) = graph.files.get(path) else {
            continue;
        };
        if let Ok(Some(prepared)) = PreparedSource::build(
            path,
            &format!("v8:{digest}"),
            fragment,
            &unit.symbols,
            &unit.imports,
        ) {
            prepared.store(&tx, project, path)?;
            stored += 1;
        }
    }
    tx.commit()?;
    timer.lap("revision.projection.bootstrap", stored);
    Ok(())
}

fn append_batch(
    graph: &mut RevisionGraph,
    tasks: &mut Vec<(&ProjectedSource, Vec<u8>)>,
    links: &mut ResolvedLinks,
    symbol_cursor: &mut usize,
) -> Result<()> {
    if tasks.is_empty() {
        return Ok(());
    }
    let decode = |(source, payload): &(&ProjectedSource, Vec<u8>)| -> Result<RevisionGraph> {
        let raw = revision_cache::decode_source(payload)?.context("invalid source projection")?;
        ensure!(
            raw.files.is_empty() && raw.symbols.iter().all(|symbol| symbol.path == source.path),
            "source projection path mismatch"
        );
        Ok(raw)
    };
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    let decoded = if workers == 1 || tasks.len() == 1 {
        tasks.iter().map(decode).collect::<Result<Vec<_>>>()?
    } else {
        std::thread::scope(|scope| -> Result<Vec<_>> {
            let chunk = tasks.len().div_ceil(workers);
            let jobs = tasks
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || part.iter().map(decode).collect::<Result<Vec<_>>>())
                })
                .collect::<Vec<_>>();
            let mut result = Vec::with_capacity(tasks.len());
            for job in jobs {
                result
                    .extend(job.join().map_err(|_| {
                        anyhow::anyhow!("source projection decode worker failed")
                    })??);
            }
            Ok(result)
        })?
    };
    for ((source, _), mut raw) in tasks.drain(..).zip(decoded) {
        let digest = source
            .digest
            .strip_prefix("v8:")
            .context("invalid source digest")?;
        graph.files.insert(source.path.clone(), digest.to_owned());
        let end = *symbol_cursor + raw.symbols.len();
        // The symbol rows must still be in canonical parser order, as for the
        // normal matching_revision proof. Validate the projected file's exact
        // symbols against the live rows before resolving its raw sites.
        ensure!(
            graph.symbols.get(*symbol_cursor..end) == Some(raw.symbols.as_slice()),
            "source projection symbol mismatch"
        );
        *symbol_cursor = end;
        graph.externals.append(&mut raw.externals);
        for mut relation in raw.relations {
            links.apply_relation(&mut relation);
            if keep_relation(&relation) {
                graph.relations.push(relation);
            } else if relation.kind == "CALLS" {
                graph
                    .unresolved_calls
                    .push(links.unresolved_call(&relation));
            }
        }
    }
    Ok(())
}

/// Read authenticated projections in certificate source order. A missing,
/// stale or damaged entry is an ordinary cache miss; the caller can reuse
/// its Git blobs for the normal full graph path. Decode bounded batches in
/// parallel and preserve deterministic site order on the caller's thread.
pub(super) fn load(
    db: &Connection,
    sources: &[ProjectedSource],
    symbols: Vec<crate::RevSymbol>,
    links: &mut ResolvedLinks,
) -> Result<Option<RevisionGraph>> {
    let mut timer = IndexTimer::start();
    let mut graph = RevisionGraph {
        symbols,
        ..Default::default()
    };
    let mut symbol_cursor = 0;
    let mut stmt = db.prepare_cached(
        "SELECT payload,checksum FROM code_graph_projection
         WHERE file=?1 AND version=?2 AND digest=?3 AND fragment=?4 AND length(payload)<=?5",
    )?;
    let version = revision_reuse::version();
    let mut tasks = Vec::with_capacity(64);
    let mut bytes = 0;
    let mut total_bytes = 0;
    for source in sources {
        let row: Option<(Vec<u8>, [u8; 32])> = stmt
            .query_row(
                params![
                    source.file,
                    version,
                    source.digest,
                    source.fragment,
                    revision_cache::MAX_STORED_BYTES as i64
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((payload, expected)) = row else {
            return Ok(None);
        };
        if checksum(&version, &source.digest, &source.fragment, &payload) != expected {
            return Ok(None);
        }
        let Ok(Some(expanded)) = zstd::zstd_safe::get_frame_content_size(&payload) else {
            return Ok(None);
        };
        if expanded > revision_cache::MAX_EXPANDED_BYTES as u64 {
            return Ok(None);
        }
        let expanded = expanded as usize;
        if !tasks.is_empty() && (tasks.len() >= 64 || bytes + expanded > 32 * 1024 * 1024) {
            append_batch(&mut graph, &mut tasks, links, &mut symbol_cursor)?;
            bytes = 0;
        }
        bytes += expanded;
        total_bytes += payload.len();
        tasks.push((source, payload));
    }
    append_batch(&mut graph, &mut tasks, links, &mut symbol_cursor)?;
    ensure!(
        symbol_cursor == graph.symbols.len(),
        "source projection omitted symbols"
    );
    timer.record(
        "revision.projection.load",
        "source_hits",
        sources.len(),
        total_bytes,
    );
    Ok(Some(graph))
}
