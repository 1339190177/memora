//! File-bound raw graph facts for a certified Code Graph. The parser payload
//! still owns the full index facts; this cache retains the exact ordered
//! revision sites, including duplicates discarded by the live SQL linker.
use super::{ResolvedLinks, RevisionGraph, resolved};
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

pub(super) fn read_raw(
    db: &Connection,
    source: &ProjectedSource,
) -> Result<Option<(Vec<u8>, [u8; 32])>> {
    let version = revision_reuse::version();
    let row: Option<(Vec<u8>, [u8; 32])> = db
        .prepare_cached(
            "SELECT payload,checksum FROM code_graph_projection
         WHERE file=?1 AND version=?2 AND digest=?3 AND fragment=?4 AND length(payload)<=?5",
        )?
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
    Ok(row.and_then(|(payload, expected)| {
        (checksum(&version, &source.digest, &source.fragment, &payload) == expected)
            .then_some((payload, expected))
    }))
}

fn raw_binding(db: &Connection, source: &ProjectedSource) -> Result<Option<[u8; 32]>> {
    Ok(db.prepare_cached(
        "SELECT checksum FROM code_graph_projection WHERE file=?1 AND version=?2 AND digest=?3 AND fragment=?4 AND length(payload)<=?5",
    )?.query_row(params![source.file,revision_reuse::version(),source.digest,source.fragment,revision_cache::MAX_STORED_BYTES as i64], |row| row.get(0)).optional()?)
}

struct Plan<'a> {
    source: &'a ProjectedSource,
    raw: [u8; 32],
    reused: bool,
}

enum Decoded {
    Resolved(Box<RevisionGraph>),
    Raw(Vec<u8>),
}

struct Assembly<'a> {
    db: &'a Connection,
    graph: RevisionGraph,
    links: ResolvedLinks,
    symbols: &'a [crate::RevSymbol],
    symbol_cursor: usize,
    inventory: &'a [u8; 32],
    endpoints: resolved::Endpoints<'a>,
    cache_active: bool,
    segments: Vec<revision_cache::CacheSegment>,
}

impl Assembly<'_> {
    fn append_batch(&mut self, tasks: &mut Vec<(&Plan<'_>, Vec<u8>)>) -> Result<()> {
        if tasks.is_empty() {
            return Ok(());
        }
        let decode = |(plan, payload): &(&Plan<'_>, Vec<u8>)| -> Result<Decoded> {
            if plan.reused {
                Ok(Decoded::Resolved(Box::new(
                    revision_cache::decode_source(payload)?
                        .context("invalid resolved source projection")?,
                )))
            } else {
                Ok(Decoded::Raw(revision_cache::expand_source(payload)?))
            }
        };
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8);
        let decoded = if workers == 1 || tasks.len() == 1 {
            tasks.iter().map(decode).collect::<Result<Vec<_>>>()?
        } else {
            std::thread::scope(|scope| -> Result<Vec<_>> {
                let jobs = tasks
                    .chunks(tasks.len().div_ceil(workers))
                    .map(|part| {
                        scope.spawn(move || part.iter().map(decode).collect::<Result<Vec<_>>>())
                    })
                    .collect::<Vec<_>>();
                let mut result = Vec::with_capacity(tasks.len());
                for job in jobs {
                    result.extend(job.join().map_err(|_| {
                        anyhow::anyhow!("source projection decode worker failed")
                    })??);
                }
                Ok(result)
            })?
        };
        for ((plan, payload), decoded) in tasks.drain(..).zip(decoded) {
            let mut chunk = match decoded {
                Decoded::Resolved(graph) => *graph,
                Decoded::Raw(bytes) => revision_cache::project_raw_source(&bytes, &mut self.links)?,
            };
            let source = plan.source;
            let digest = source
                .digest
                .strip_prefix("v8:")
                .context("invalid source digest")?;
            let end = self.symbol_cursor + chunk.symbols.len();
            ensure!(
                self.symbols.get(self.symbol_cursor..end) == Some(chunk.symbols.as_slice())
                    && chunk.symbols.iter().all(|s| s.path == source.path),
                "source projection symbol mismatch"
            );
            self.symbol_cursor = end;
            let (chunk, encoded) = if plan.reused {
                ensure!(
                    chunk.files.len() == 1
                        && chunk
                            .files
                            .get(&source.path)
                            .is_some_and(|value| value == digest)
                        && self.endpoints.valid(&chunk),
                    "resolved source binding mismatch"
                );
                let encoded = revision_cache::CacheSegment {
                    payload,
                    logical_bytes: chunk.cache_logical_bytes,
                };
                (chunk, Some(encoded))
            } else {
                ensure!(
                    chunk.files.is_empty(),
                    "raw source projection contains files"
                );
                chunk.files.insert(source.path.clone(), digest.to_owned());
                let (chunk, encoded) = self.endpoints.prepare(chunk);
                if self.cache_active
                    && let Some(payload) = &encoded
                {
                    resolved::store(self.db, source, self.inventory, &plan.raw, &payload.payload)?;
                }
                (chunk, encoded)
            };
            if let Some(encoded) = encoded {
                self.segments.push(encoded);
            }
            resolved::append(&mut self.graph, chunk);
        }
        Ok(())
    }
}

/// All proofs and chunk reads refer to the same SQLite snapshot. Only missing
/// sources query raw resolver evidence; derived edges are always read globally.
pub(super) fn load(
    db: &Connection,
    project: &str,
    sources: &[ProjectedSource],
    symbols: Vec<crate::RevSymbol>,
    inventory: &[u8; 32],
    cache_active: bool,
) -> Result<Option<RevisionGraph>> {
    let mut timer = IndexTimer::start();
    let mut plans = Vec::with_capacity(sources.len());
    let mut missing = Vec::new();
    for source in sources {
        let Some(raw) = raw_binding(db, source)? else {
            return Ok(None);
        };
        let reused = cache_active && resolved::has(db, source, inventory, &raw)?;
        if !reused {
            missing.push(source.file);
        }
        plans.push(Plan {
            source,
            raw,
            reused,
        });
    }
    timer.record(
        "revision.resolved.lookup",
        "hit",
        sources.len() - missing.len(),
        missing.len(),
    );
    let links = if missing.len() == sources.len() {
        ResolvedLinks::read(db, project, &symbols)?
    } else {
        ResolvedLinks::read_selected(db, project, &symbols, &missing)?
    };
    timer.lap(
        "revision.links.reuse_read",
        links.relations.len() + links.calls.len(),
    );
    let mut assembly = Assembly {
        db,
        graph: RevisionGraph::default(),
        links,
        symbols: &symbols,
        symbol_cursor: 0,
        inventory,
        endpoints: resolved::Endpoints::new(&symbols, sources)?,
        cache_active,
        segments: Vec::with_capacity(sources.len() + 1),
    };
    let mut tasks = Vec::with_capacity(64);
    let mut bytes = 0;
    let mut total_bytes = 0;
    for plan in &plans {
        // Verify the raw projection as well as the resolved chunk; a stale or
        // damaged raw cache must still take the established repair path.
        let Some((raw, checksum)) = read_raw(db, plan.source)? else {
            return Ok(None);
        };
        ensure!(
            checksum == plan.raw,
            "raw projection checksum changed in snapshot"
        );
        let payload = if plan.reused {
            resolved::read(db, plan.source, inventory, &plan.raw)?
                .context("invalid resolved source cache")?
        } else {
            raw
        };
        let Ok(Some(expanded)) = zstd::zstd_safe::get_frame_content_size(&payload) else {
            return Ok(None);
        };
        if expanded > revision_cache::MAX_EXPANDED_BYTES as u64 {
            return Ok(None);
        }
        let expanded = expanded as usize;
        if !tasks.is_empty() && (tasks.len() >= 64 || bytes + expanded > 32 * 1024 * 1024) {
            assembly.append_batch(&mut tasks)?;
            bytes = 0;
        }
        bytes += expanded;
        total_bytes += payload.len();
        tasks.push((plan, payload));
    }
    assembly.append_batch(&mut tasks)?;
    ensure!(
        assembly.symbol_cursor == symbols.len(),
        "source projection omitted symbols"
    );
    let mut derived = RevisionGraph::default();
    assembly.links.append_derived(&mut derived);
    let (derived, encoded) = assembly.endpoints.prepare(derived);
    if let Some(encoded) = encoded {
        assembly.segments.push(encoded);
    }
    resolved::append(&mut assembly.graph, derived);
    let Assembly {
        mut graph,
        segments,
        ..
    } = assembly;
    graph.symbols = symbols;
    if segments.len() == sources.len() + 1 {
        graph.cache_segments = segments;
    }
    timer.record(
        "revision.projection.load",
        "source_hits",
        sources.len(),
        total_bytes,
    );
    Ok(Some(graph))
}
