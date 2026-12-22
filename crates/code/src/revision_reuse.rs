//! Evidence that a working index's relations match a committed graph. Keep
//! the individual source proofs so a verified refresh can advance the proof.
use crate::{
    blob, git,
    imports::Import,
    parse::{self, Symbol, TraitImpl},
    resolve::{self, Files, PathDeps},
    revision::RevisionGraph,
    revision_paths::RevisionPaths,
    tree,
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(crate) fn version() -> [u8; 32] {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        hash.update(&blob::version());
        for source in [
            include_str!("lib.rs"),
            include_str!("identity.rs"),
            include_str!("refresh.rs"),
            include_str!("resolve.rs"),
            include_str!("graph.rs"),
            include_str!("relations.rs"),
            include_str!("relations/clones.rs"),
            include_str!("similarity.rs"),
            include_str!("similarity/incremental.rs"),
            include_str!("similarity/index.rs"),
            include_str!("revision.rs"),
            include_str!("revision/raw_audit.rs"),
            include_str!("revision/batched.rs"),
            include_str!("revision/projection.rs"),
            include_str!("revision/resolved.rs"),
            include_str!("revision/groups.rs"),
            include_str!("revision_cache.rs"),
            include_str!("revision_reuse.rs"),
            include_str!("schema.sql"),
            include_str!("tree.rs"),
        ] {
            hash.update(source.as_bytes());
        }
        *hash.finalize().as_bytes()
    })
}

/// Hash the ordered, relation-bearing projection actually inserted in SQLite.
/// Index-only chunks, search postings and operation evidence are irrelevant to
/// the linker. Comparing this projection also catches path-dependent parse
/// facts that cannot be certified by content hashes alone.
#[derive(Default)]
pub(crate) struct Inputs {
    sources: BTreeMap<String, [u8; 32]>,
    hash: blake3::Hasher,
    buffer: Vec<u8>,
}

impl Inputs {
    pub(crate) fn add_source(
        &mut self,
        path: &str,
        symbols: &[Symbol],
        imports: &[Import],
        impls: &[TraitImpl],
        package: Option<&str>,
    ) -> Result<[u8; 32]> {
        let fragment =
            Self::source_fragment(&mut self.buffer, path, symbols, imports, impls, package)?;
        self.add_fragment(path, fragment);
        Ok(*fragment.as_bytes())
    }

    pub(crate) fn source_fragments(&self) -> &BTreeMap<String, [u8; 32]> {
        &self.sources
    }

    pub(crate) fn remove_source(&mut self, path: &str) {
        self.sources.remove(path);
    }

    fn source_fragment(
        buffer: &mut Vec<u8>,
        path: &str,
        symbols: &[Symbol],
        imports: &[Import],
        impls: &[TraitImpl],
        package: Option<&str>,
    ) -> Result<blake3::Hash> {
        serde_json::to_writer(
            &mut *buffer,
            &(path, imports, impls, package, symbols.len()),
        )?;
        for symbol in symbols {
            serde_json::to_writer(
                &mut *buffer,
                &(
                    &symbol.name,
                    &symbol.qualified,
                    &symbol.kind,
                    symbol.start,
                    symbol.end,
                    symbol.is_test,
                    &symbol.signature,
                    &symbol.body_hash,
                    &symbol.similarity_sketch,
                    &symbol.calls,
                    parse::relation_sites(symbol),
                ),
            )?;
        }
        let fragment = blake3::hash(buffer);
        buffer.clear();
        Ok(fragment)
    }

    fn add_fragment(&mut self, path: &str, fragment: blake3::Hash) {
        self.sources.insert(path.to_owned(), *fragment.as_bytes());
    }

    fn from_graph(graph: &RevisionGraph, workers: usize) -> Result<Self> {
        let mut inputs = Self::default();
        if workers <= 1 || graph.parsed.len() < 32 {
            for (path, unit) in &graph.parsed {
                inputs.add_source(
                    path,
                    &unit.symbols,
                    &unit.imports,
                    &unit.impls,
                    unit.package.as_deref(),
                )?;
            }
            return Ok(inputs);
        }

        // BTreeMap order matches the initial index insertion order. Hash
        // disjoint ranges concurrently and aggregate their fixed-size hashes
        // in the same path order, independent of worker completion order.
        let units = graph.parsed.iter().collect::<Vec<_>>();
        let chunk_size = units.len().div_ceil(workers);
        std::thread::scope(|scope| -> Result<()> {
            let handles = units
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || -> Result<Vec<(&str, blake3::Hash)>> {
                        let mut buffer = Vec::new();
                        chunk
                            .iter()
                            .map(|(path, unit)| {
                                let fragment = Self::source_fragment(
                                    &mut buffer,
                                    path,
                                    &unit.symbols,
                                    &unit.imports,
                                    &unit.impls,
                                    unit.package.as_deref(),
                                )?;
                                Ok((path.as_str(), fragment))
                            })
                            .collect()
                    })
                })
                .collect::<Vec<_>>();
            for handle in handles {
                let fragments = handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("relation input proof worker failed"))??;
                for (path, fragment) in fragments {
                    inputs.add_fragment(path, fragment);
                }
            }
            Ok(())
        })?;
        Ok(inputs)
    }

    fn add_manifests(&mut self, manifests: &[(PathBuf, String)]) -> Result<()> {
        serde_json::to_writer(&mut self.buffer, manifests)?;
        self.flush();
        Ok(())
    }

    fn add_documents(&mut self, documents: &[PathBuf]) -> Result<()> {
        serde_json::to_writer(&mut self.buffer, documents)?;
        self.flush();
        Ok(())
    }

    fn flush(&mut self) {
        self.hash.update(&self.buffer);
        self.buffer.clear();
    }

    fn digest(&self) -> [u8; 32] {
        Self::aggregate(&self.sources, self.hash.finalize().as_bytes())
    }

    fn aggregate(sources: &BTreeMap<String, [u8; 32]>, context: &[u8; 32]) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        hash.update(b"memora-index-relation-inputs-v2");
        hash.update(&(sources.len() as u64).to_le_bytes());
        for fragment in sources.values() {
            hash.update(fragment);
        }
        hash.update(context);
        *hash.finalize().as_bytes()
    }
}

#[derive(Serialize, Deserialize)]
struct CertificateFragments {
    sources: BTreeMap<String, [u8; 32]>,
    context: [u8; 32],
    // Number of distinct LSH candidates before score/body-hash filtering.
    // The candidate limit itself represents a saturated count.
    #[serde(default)]
    lsh_candidates: Option<usize>,
    #[serde(default)]
    lsh_candidates_digest: Option<[u8; 32]>,
}

fn lsh_candidates_digest(inputs: &[u8], count: usize) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-lsh-candidate-count-v1");
    hash.update(inputs);
    hash.update(&(count as u64).to_le_bytes());
    *hash.finalize().as_bytes()
}

pub(crate) struct IndexCertificate {
    pub(crate) inputs: Inputs,
    /// The live raw parser rows were verified or produced by this writer.
    /// A snapshot-only proof can serve the same input but cannot justify
    /// incremental relinking after the underlying parser rows change.
    pub(crate) trusted: bool,
    pub(crate) lsh_candidates: Option<usize>,
}

pub(crate) fn certify_index(
    db: &Connection,
    project: &str,
    repository: &[u8; 32],
    mut inputs: Inputs,
    manifests: &[(PathBuf, String)],
    trusted: bool,
    lsh_candidates: Option<usize>,
) -> Result<()> {
    let mut timer = crate::IndexTimer::start();
    // After a structural edit the working index may have a different file
    // insertion order. Do not certify a different resolver search order.
    let mut stmt = db.prepare_cached(
        "SELECT f.path,b.version,b.repository,b.digest,f.digest FROM code_file f
         JOIN code_blob_ref r ON r.file=f.id JOIN code_blob b ON b.id=r.blob
         WHERE f.project=? ORDER BY f.id",
    )?;
    let mut rows = stmt.query([project])?;
    for path in inputs.sources.keys() {
        let Some(row) = rows.next()? else {
            revoke(db, project)?;
            return Ok(());
        };
        if row.get_ref(0)?.as_str()? != path
            || row.get_ref(1)?.as_blob()? != blob::version().as_slice()
            || row.get_ref(2)?.as_blob()? != repository.as_slice()
            || row.get_ref(3)?.as_str()? != row.get_ref(4)?.as_str()?
        {
            revoke(db, project)?;
            return Ok(());
        }
    }
    if rows.next()?.is_some() {
        revoke(db, project)?;
        return Ok(());
    }
    drop(rows);
    drop(stmt);
    inputs.add_manifests(manifests)?;
    let Some(documents) = inert_documents(db, project, manifests)? else {
        revoke(db, project)?;
        return Ok(());
    };
    inputs.add_documents(&documents)?;
    timer.lap("refresh.relation_certificate.documents", documents.len());
    write_certificate(db, project, repository, &inputs, trusted, lsh_candidates)
}

fn write_certificate(
    db: &Connection,
    project: &str,
    repository: &[u8; 32],
    inputs: &Inputs,
    trusted: bool,
    lsh_candidates: Option<usize>,
) -> Result<()> {
    let lsh_candidates = if trusted {
        crate::similarity::index::ensure_indexes(db)?;
        Some(match lsh_candidates {
            Some(count) => count,
            None => crate::similarity::index::count_project(db, project)?,
        })
    } else {
        None
    };
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_relation_certificate(
        project TEXT PRIMARY KEY, version BLOB NOT NULL, repository BLOB NOT NULL,
        inputs BLOB NOT NULL, fragments BLOB, trusted INTEGER NOT NULL DEFAULT 0
    );
    CREATE TRIGGER IF NOT EXISTS code_relation_certificate_insert AFTER INSERT ON code_file BEGIN
        DELETE FROM code_relation_certificate WHERE project=new.project;
    END;
    CREATE TRIGGER IF NOT EXISTS code_relation_certificate_update AFTER UPDATE ON code_file BEGIN
        DELETE FROM code_relation_certificate WHERE project IN (old.project,new.project);
    END;
    CREATE TRIGGER IF NOT EXISTS code_relation_certificate_delete AFTER DELETE ON code_file BEGIN
        DELETE FROM code_relation_certificate WHERE project=old.project;
    END;",
    )?;
    // Earlier certificate tables have the same primary key and invalidation
    // triggers but no per-source fragments. Upgrade in the signing transaction.
    memora_storage::add_column_if_missing(db, "code_relation_certificate", "fragments", "BLOB")?;
    memora_storage::add_column_if_missing(
        db,
        "code_relation_certificate",
        "trusted",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    install_relation_triggers(db)?;
    let digest = inputs.digest();
    db.execute(
        "INSERT OR REPLACE INTO code_relation_certificate(project,version,repository,inputs,fragments,trusted)
        VALUES(?,?,?,?,?,?)",
        params![
            project,
            version(),
            repository,
            digest,
            serde_json::to_vec(&CertificateFragments {
                sources: inputs.sources.clone(),
                context: *inputs.hash.finalize().as_bytes(),
                lsh_candidates,
                lsh_candidates_digest: lsh_candidates.map(|count| lsh_candidates_digest(&digest, count)),
            })?,
            trusted
        ],
    )?;
    Ok(())
}

/// Normal refreshes revoke the proof on their first code_file mutation.
/// Also invalidate it for graph-row changes made by a maintenance tool or
/// older writer that edits the stored evidence without changing a file.
fn install_relation_triggers(db: &Connection) -> Result<()> {
    let tables = [
        ("code_symbol", "file", false),
        ("code_import", "file", false),
        ("code_impl", "file", false),
        ("code_package", "file", false),
        ("code_go_module", "file", false),
        ("code_blob_ref", "file", false),
        ("code_call", "caller", true),
        ("code_rel", "src", true),
    ];
    for (table, foreign_key, through_symbol) in tables {
        let project = |row: &str| {
            if through_symbol {
                format!(
                    "(SELECT f.project FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE s.id={row}.{foreign_key})"
                )
            } else {
                format!("(SELECT project FROM code_file WHERE id={row}.{foreign_key})")
            }
        };
        let old = project("old");
        let new = project("new");
        for (event, projects) in [
            ("INSERT", new.clone()),
            ("DELETE", old.clone()),
            ("UPDATE", format!("{old},{new}")),
        ] {
            db.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS certificate_{table}_{event}
                 AFTER {event} ON {table}
                 WHEN EXISTS(SELECT 1 FROM code_relation_certificate) BEGIN
                     DELETE FROM code_relation_certificate WHERE project IN ({projects});
                 END;"
            ))?;
        }
    }
    db.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS certificate_code_blob_update AFTER UPDATE ON code_blob
         WHEN EXISTS(SELECT 1 FROM code_relation_certificate) BEGIN
             DELETE FROM code_relation_certificate WHERE project IN (
                 SELECT f.project FROM code_blob_ref r JOIN code_file f ON f.id=r.file
                 WHERE r.blob IN (old.id,new.id));
         END;",
    )?;
    Ok(())
}

/// Read the prior proof before file-change triggers revoke it. The caller
/// may advance only the source fragments covered by its refresh transition.
pub(crate) fn index_certificate(
    db: &Connection,
    project: &str,
    repository: &[u8; 32],
) -> Result<Option<IndexCertificate>> {
    if !certificate_exists(db)?
        || !db.prepare_cached(
            "SELECT 1 FROM code_relation_certificate WHERE project=? AND version=? AND repository=?",
        )?.exists(params![project, version(), repository])?
    {
        return Ok(None);
    }
    let (fragments, trusted, digest): (Option<Vec<u8>>, bool, Vec<u8>) = db.query_row(
        "SELECT fragments,trusted,inputs FROM code_relation_certificate WHERE project=? AND version=? AND repository=?",
        params![project, version(), repository],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let Some(proof) =
        fragments.and_then(|bytes| serde_json::from_slice::<CertificateFragments>(&bytes).ok())
    else {
        return Ok(None);
    };
    if digest.as_slice() != Inputs::aggregate(&proof.sources, &proof.context).as_slice() {
        return Ok(None);
    }
    Ok(Some(IndexCertificate {
        inputs: Inputs {
            sources: proof.sources,
            ..Default::default()
        },
        trusted,
        lsh_candidates: proof.lsh_candidates.filter(|count| {
            proof.lsh_candidates_digest == Some(lsh_candidates_digest(&digest, *count))
        }),
    }))
}

/// A full index stores Markdown FTS rows. These have no parsed relations but
/// may supply a path candidate to the linker (e.g. a literal C include).
/// Prove once at index time that removing these paths leaves every binding
/// unchanged. The certificate then commits to the exact documentation paths.
fn inert_documents(
    db: &Connection,
    project: &str,
    manifests: &[(PathBuf, String)],
) -> Result<Option<Vec<PathBuf>>> {
    let mut all_files = Files::new();
    let mut selected_files = Files::new();
    let mut documents = Vec::new();
    let mut stmt =
        db.prepare_cached("SELECT id,path FROM code_file WHERE project=? ORDER BY path")?;
    let mut rows = stmt.query([project])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let path = PathBuf::from(row.get::<_, String>(1)?);
        all_files.insert(path.clone(), id);
        if tree::text_file(&path) {
            documents.push(path);
        } else {
            selected_files.insert(path, id);
        }
    }
    if documents.is_empty() {
        return Ok(Some(documents));
    }
    let mut paths = PathDeps::default();
    for (manifest, src) in manifests {
        paths.collect(manifest, src);
    }
    let mut stmt = db.prepare_cached(
        "SELECT f.path,i.module,i.original FROM code_import i
        JOIN code_file f ON f.id=i.file WHERE f.project=? AND i.module<>''",
    )?;
    let mut rows = stmt.query([project])?;
    while let Some(row) = rows.next()? {
        let path = row.get_ref(0)?.as_str()?;
        // Go only considers .go paths. Other languages may use an exact
        // path, so compare bindings including ambiguities.
        if path.ends_with(".go") {
            continue;
        }
        let path = Path::new(path);
        let module = row.get_ref(1)?.as_str()?;
        let original = row.get_ref(2)?.as_str()?;
        let bind = |files| resolve::shallow_binding(files, path, module, original, &paths);
        if bind(&all_files) != bind(&selected_files) {
            return Ok(None);
        }
    }
    // Match Rust path order on every supported filesystem.
    documents.sort_unstable();
    Ok(Some(documents))
}

fn certificate_exists(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM sqlite_master WHERE type='table'
        AND name='code_relation_certificate'",
        )?
        .exists([])?)
}

pub(crate) fn revoke(db: &Connection, project: &str) -> Result<()> {
    if certificate_exists(db)? {
        db.execute(
            "DELETE FROM code_relation_certificate WHERE project=?",
            [project],
        )?;
    }
    Ok(())
}

pub(crate) fn can_reuse(
    db: &Connection,
    repo: &git::GitRepo,
    graph: &RevisionGraph,
    selected: &RevisionPaths,
) -> Result<bool> {
    let mut timer = crate::IndexTimer::start();
    let Some(project) = repo.root().to_str() else {
        return Ok(false);
    };
    if !certificate_exists(db)? {
        return Ok(false);
    }
    let repository = git::repository_key(repo.root())?;
    let certificate: Option<Vec<u8>> = db.query_row(
        "SELECT inputs FROM code_relation_certificate WHERE project=? AND version=? AND repository=?",
        params![project, version(), repository], |r| r.get(0),
    ).optional()?;
    let Some(certificate) = certificate else {
        return Ok(false);
    };
    timer.lap("revision.links.reuse_certificate", 1);
    let Some(proof) = matching_revision(db, repo, graph, selected, false)? else {
        return Ok(false);
    };
    Ok(certificate.as_slice() == proof.inputs.digest().as_slice())
}

/// A certificate candidate for an existing index. Its caller must first
/// compare the live resolved projection against an independent revision link
/// in the same transaction; matching source content alone is insufficient.
pub(crate) struct RevisionProof {
    project: String,
    repository: [u8; 32],
    inputs: Inputs,
}

impl RevisionProof {
    pub(crate) fn cache_projection(&self, db: &Connection, graph: &RevisionGraph) {
        let _ = crate::revision::projection::store_graph(
            db,
            &self.project,
            graph,
            self.inputs.source_fragments(),
        );
    }
}

pub(crate) fn revision_proof(
    db: &Connection,
    repo: &git::GitRepo,
    graph: &RevisionGraph,
    selected: &RevisionPaths,
) -> Result<Option<RevisionProof>> {
    matching_revision(db, repo, graph, selected, true)
}

pub(crate) fn certify_revision(
    db: &Connection,
    proof: &RevisionProof,
    trusted: bool,
    lsh_candidates: Option<usize>,
) -> Result<()> {
    write_certificate(
        db,
        &proof.project,
        &proof.repository,
        &proof.inputs,
        trusted,
        lsh_candidates,
    )
}

struct SourceBinding {
    file: i64,
    path: PathBuf,
    digest: String,
}

struct Inventory {
    sources: Vec<SourceBinding>,
    documents: Vec<PathBuf>,
}

// Both a full revision audit and a projected read must match the same ordered
// working-index inventory, repository and independently hashed Git content.
fn matching_inventory(
    db: &Connection,
    project: &str,
    repository: &[u8; 32],
    files: &BTreeMap<String, String>,
    manifests: &[(PathBuf, String)],
) -> Result<Option<Inventory>> {
    let mut source = files
        .iter()
        .map(|(path, digest)| (Path::new(path), digest.as_str()))
        .collect::<BTreeMap<_, _>>();
    let mut manifest_digests = manifests
        .iter()
        .map(|(path, src)| (path.as_path(), crate::digest(src)))
        .collect::<BTreeMap<_, _>>();
    // In the working index resolution manifests and source files occupy
    // disjoint passes. If the policies overlap, use the revision linker.
    if source
        .keys()
        .any(|path| manifest_digests.contains_key(path))
    {
        return Ok(None);
    }
    let mut rows = db.prepare_cached("SELECT f.id,f.path,f.digest,b.digest,b.version,b.repository
         FROM code_file f LEFT JOIN code_blob_ref r ON r.file=f.id LEFT JOIN code_blob b ON b.id=r.blob
         WHERE f.project=? ORDER BY f.id")?;
    let mut rows = rows.query([project])?;
    let mut actual_source_order = Vec::new();
    let mut actual_manifest_order = Vec::new();
    let mut documents = Vec::new();
    while let Some(row) = rows.next()? {
        let path = PathBuf::from(row.get::<_, String>(1)?);
        let digest: String = row.get(2)?;
        let blob_digest: Option<String> = row.get(3)?;
        if let Some(expected) = source.remove(path.as_path()) {
            if digest.strip_prefix("v8:") != Some(expected)
                || blob_digest.as_deref() != Some(&digest)
                || row.get::<_, Option<Vec<u8>>>(4)?.as_deref() != Some(blob::version().as_slice())
                || row.get::<_, Option<Vec<u8>>>(5)?.as_deref() != Some(repository.as_slice())
            {
                return Ok(None);
            }
            actual_source_order.push(SourceBinding {
                file: row.get(0)?,
                path,
                digest,
            });
        } else if let Some(expected) = manifest_digests.remove(path.as_path()) {
            if digest != expected || blob_digest.is_some() {
                return Ok(None);
            }
            actual_manifest_order.push(path.clone());
        } else if tree::text_file(&path) && blob_digest.is_none() {
            documents.push(path);
            continue;
        } else {
            return Ok(None);
        }
    }
    if !source.is_empty()
        || !manifest_digests.is_empty()
        || !actual_source_order
            .iter()
            .map(|binding| binding.path.as_path())
            .eq(files.keys().map(Path::new))
        || !actual_manifest_order
            .iter()
            .eq(manifests.iter().map(|(path, _)| path))
    {
        return Ok(None);
    }
    drop(rows);
    documents.sort_unstable();
    Ok(Some(Inventory {
        sources: actual_source_order,
        documents,
    }))
}

const PROJECTION_SYMBOLS_SQL: &str =
    "SELECT s.stable_id,f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,
            s.signature,s.body_hash,s.is_test,s.id
     FROM code_symbol s JOIN code_file f ON f.id=s.file
     WHERE f.project=? ORDER BY s.id";

pub(crate) fn read_projection_symbols(
    db: &Connection,
    project: &str,
) -> Result<(Vec<crate::RevSymbol>, [u8; 32])> {
    // File/row IDs, paths and stable-symbol order determine numeric endpoint
    // translation and derived return-flow receivers. A structural change
    // invalidates the resolved-source chunks, even if link rows did not change.
    let mut inventory = blake3::Hasher::new();
    inventory.update(b"memora-resolved-inventory-v1");
    let mut files =
        db.prepare_cached("SELECT id,path FROM code_file WHERE project=? ORDER BY id")?;
    let mut rows = files.query([project])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let path = row.get_ref(1)?.as_str()?;
        inventory.update(&id.to_le_bytes());
        inventory.update(&(path.len() as u64).to_le_bytes());
        inventory.update(path.as_bytes());
    }
    inventory.update(b"symbols");
    let mut stmt = db.prepare_cached(PROJECTION_SYMBOLS_SQL)?;
    let mut rows = stmt.query([project])?;
    let mut symbols = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(1)?;
        let stable: String = row.get(0)?;
        let row_id: i64 = row.get(10)?;
        inventory.update(&row_id.to_le_bytes());
        inventory.update(&(stable.len() as u64).to_le_bytes());
        inventory.update(stable.as_bytes());
        inventory.update(&(path.len() as u64).to_le_bytes());
        inventory.update(path.as_bytes());
        let language = crate::identity::language(&path).into();
        symbols.push(crate::RevSymbol {
            id: stable,
            path,
            name: row.get(2)?,
            qualified: row.get(3)?,
            kind: row.get(4)?,
            start: row.get::<_, i64>(5)? as usize,
            end: row.get::<_, i64>(6)? as usize,
            signature: row.get(7)?,
            body_hash: row.get(8)?,
            is_test: row.get(9)?,
            language,
        });
    }
    Ok((symbols, *inventory.finalize().as_bytes()))
}

pub(crate) fn matching_symbols(
    db: &Connection,
    project: &str,
    expected: &[crate::RevSymbol],
) -> Result<bool> {
    // Numeric symbol IDs affect resolver iteration order and generated return
    // receivers. File order alone does not establish symbol order after edits.
    let mut symbols = db.prepare_cached(PROJECTION_SYMBOLS_SQL)?;
    let mut rows = symbols.query([project])?;
    for symbol in expected {
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        if row.get_ref(0)?.as_str()? != symbol.id
            || row.get_ref(1)?.as_str()? != symbol.path
            || row.get_ref(2)?.as_str()? != symbol.name
            || row.get_ref(3)?.as_str()? != symbol.qualified
            || row.get_ref(4)?.as_str()? != symbol.kind
            || row.get::<_, i64>(5)? != symbol.start as i64
            || row.get::<_, i64>(6)? != symbol.end as i64
            || row.get_ref(7)?.as_str()? != symbol.signature
            || row.get_ref(8)?.as_str()? != symbol.body_hash
            || row.get::<_, bool>(9)? != symbol.is_test
        {
            return Ok(false);
        }
    }
    if rows.next()?.is_some() {
        return Ok(false);
    }
    drop(rows);
    Ok(true)
}

/// Authenticated source bindings for the lightweight projection. The source
/// fragment is the exact one from the trusted certificate, not a new hash of
/// the large parser payload.
pub(crate) struct ProjectedSource {
    pub(crate) file: i64,
    pub(crate) path: String,
    pub(crate) digest: String,
    pub(crate) fragment: [u8; 32],
}

pub(crate) fn projection_sources(
    db: &Connection,
    repo: &git::GitRepo,
    files: &BTreeMap<String, String>,
    manifests: &[(PathBuf, String)],
) -> Result<Option<Vec<ProjectedSource>>> {
    let Some(project) = repo.root().to_str() else {
        return Ok(None);
    };
    if !certificate_exists(db)? {
        return Ok(None);
    }
    let repository = git::repository_key(repo.root())?;
    let proof: Option<(Vec<u8>, Vec<u8>)> = db
        .query_row(
            "SELECT inputs,fragments FROM code_relation_certificate
         WHERE project=? AND repository=? AND version=? AND trusted=1 AND fragments IS NOT NULL",
            params![project, repository, version()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((digest, fragments)) = proof else {
        return Ok(None);
    };
    let Ok(proof) = serde_json::from_slice::<CertificateFragments>(&fragments) else {
        return Ok(None);
    };
    if digest.as_slice() != Inputs::aggregate(&proof.sources, &proof.context).as_slice()
        || !proof.sources.keys().eq(files.keys())
    {
        return Ok(None);
    }
    let Some(inventory) = matching_inventory(db, project, &repository, files, manifests)? else {
        return Ok(None);
    };
    let mut context = Inputs::default();
    context.add_manifests(manifests)?;
    context.add_documents(&inventory.documents)?;
    if context.hash.finalize().as_bytes() != &proof.context {
        return Ok(None);
    }
    let mut sources = Vec::with_capacity(inventory.sources.len());
    for binding in inventory.sources {
        let Some(path) = binding.path.to_str() else {
            return Ok(None);
        };
        let Some(fragment) = proof.sources.get(path) else {
            return Ok(None);
        };
        sources.push(ProjectedSource {
            file: binding.file,
            path: path.to_owned(),
            digest: binding.digest,
            fragment: *fragment,
        });
    }
    Ok(Some(sources))
}

fn matching_revision(
    db: &Connection,
    repo: &git::GitRepo,
    graph: &RevisionGraph,
    selected: &RevisionPaths,
    verify_documents: bool,
) -> Result<Option<RevisionProof>> {
    let mut timer = crate::IndexTimer::start();
    let Some(project) = repo.root().to_str() else {
        return Ok(None);
    };
    if !graph.unreadable_sources.is_empty()
        || graph.files.len() != selected.source.len()
        || graph.parsed.len() != graph.files.len()
        || graph.manifests.len() != selected.manifests.len()
    {
        return Ok(None);
    }
    let repository = git::repository_key(repo.root())?;

    let Some(inventory) =
        matching_inventory(db, project, &repository, &graph.files, &graph.manifests)?
    else {
        return Ok(None);
    };
    if !matching_symbols(db, project, &graph.symbols)? {
        return Ok(None);
    }
    let documents = inventory.documents;
    if verify_documents
        && inert_documents(db, project, &graph.manifests)?.as_ref() != Some(&documents)
    {
        return Ok(None);
    }
    timer.lap("revision.links.reuse_inventory", graph.files.len());

    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    let mut inputs = Inputs::from_graph(graph, workers)?;
    inputs.add_manifests(&graph.manifests)?;
    inputs.add_documents(&documents)?;
    timer.lap("revision.links.reuse_projection", graph.symbols.len());
    Ok(Some(RevisionProof {
        project: project.to_owned(),
        repository,
        inputs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CodeIndex, RevisionPathRules, revision::RevisionDepth};
    use std::{fs, process::Command, sync::Arc};

    fn git(root: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn parallel_projection_keeps_index_input_order() -> Result<()> {
        let mut graph = RevisionGraph::default();
        for ordinal in 0..101 {
            graph.parsed.insert(
                format!("source_{ordinal:04}.py"),
                Arc::new(crate::revision::ParsedUnit {
                    symbols: vec![Symbol {
                        name: format!("function_{ordinal}"),
                        ..Symbol::default()
                    }],
                    ..Default::default()
                }),
            );
        }
        let serial = Inputs::from_graph(&graph, 1)?.digest();
        assert_eq!(serial, Inputs::from_graph(&graph, 4)?.digest());
        assert_eq!(serial, Inputs::from_graph(&graph, 8)?.digest());
        Ok(())
    }

    #[test]
    fn reuse_requires_certified_identical_inputs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "test"]);
        fs::write(root.join("app.py"), "from helper import run\nrun()\n")?;
        fs::write(root.join("helper.py"), "def run():\n    pass\n")?;
        fs::write(root.join("README.md"), "Documentation\n")?;
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "initial"]);
        let project = root.to_str().unwrap();
        let repo = git::GitRepo::open(project)?;
        let commit = repo.resolve("HEAD")?;
        let rules = RevisionPathRules::default();
        let selected = rules.select(&repo, &commit)?;
        let graph =
            RevisionGraph::load_selected(&repo, &commit, None, &selected, RevisionDepth::Resolved)?;
        let db = Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        assert!(can_reuse(&db, &repo, &graph, &selected)?);
        index.refresh()?;
        assert!(can_reuse(&db, &repo, &graph, &selected)?);

        // A pre-certificate writer changes files without calling revoke().
        // Reverting the digest cannot resurrect the old relation proof.
        let older_writer_db = Connection::open_in_memory()?;
        CodeIndex::new(&older_writer_db, project).refresh()?;
        assert!(can_reuse(&older_writer_db, &repo, &graph, &selected)?);
        let previous: String = older_writer_db.query_row(
            "SELECT digest FROM code_file WHERE project=? AND path='helper.py'",
            [project],
            |row| row.get(0),
        )?;
        older_writer_db.execute(
            "UPDATE code_file SET digest='changed' WHERE project=? AND path='helper.py'",
            [project],
        )?;
        older_writer_db.execute(
            "UPDATE code_file SET digest=? WHERE project=? AND path='helper.py'",
            params![previous, project],
        )?;
        assert!(!can_reuse(&older_writer_db, &repo, &graph, &selected)?);

        // A maintenance writer can modify stored graph evidence without
        // changing code_file. Restoring the row must not resurrect trust.
        let maintenance_db = Connection::open_in_memory()?;
        CodeIndex::new(&maintenance_db, project).refresh()?;
        assert!(can_reuse(&maintenance_db, &repo, &graph, &selected)?);
        let body: String = maintenance_db.query_row(
            "SELECT body_hash FROM code_symbol WHERE name='run'",
            [],
            |row| row.get(0),
        )?;
        maintenance_db.execute(
            "UPDATE code_symbol SET body_hash='changed' WHERE name='run'",
            [],
        )?;
        maintenance_db.execute(
            "UPDATE code_symbol SET body_hash=? WHERE name='run'",
            [body],
        )?;
        assert!(!can_reuse(&maintenance_db, &repo, &graph, &selected)?);

        let filtered = RevisionPathRules::from_patterns(&["helper.py".to_owned()], &[])?;
        let selected_filtered = filtered.select(&repo, &commit)?;
        let filtered_graph = RevisionGraph::load_selected(
            &repo,
            &commit,
            None,
            &selected_filtered,
            RevisionDepth::Resolved,
        )?;
        assert!(!can_reuse(&db, &repo, &filtered_graph, &selected_filtered)?);

        fs::write(root.join("helper.py"), "def run():\n    return 1\n")?;
        index.refresh()?;
        assert!(!can_reuse(&db, &repo, &graph, &selected)?);
        fs::write(root.join("helper.py"), "def run():\n    pass\n")?;
        index.refresh()?;
        assert!(can_reuse(&db, &repo, &graph, &selected)?);
        Ok(())
    }

    #[test]
    fn documentation_imports_prevent_reuse() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "test"]);
        fs::write(
            root.join("app.c"),
            "#include \"README.md\"\nint run() { return 0; }\n",
        )?;
        fs::write(root.join("README.md"), "Documentation\n")?;
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "initial"]);
        let project = root.to_str().unwrap();
        let repo = git::GitRepo::open(project)?;
        let commit = repo.resolve("HEAD")?;
        let selected = RevisionPathRules::default().select(&repo, &commit)?;
        let graph =
            RevisionGraph::load_selected(&repo, &commit, None, &selected, RevisionDepth::Resolved)?;
        let db = Connection::open_in_memory()?;
        CodeIndex::new(&db, project).refresh()?;
        assert!(!can_reuse(&db, &repo, &graph, &selected)?);
        Ok(())
    }
}
