//! Graph facts for a committed tree and build depth. Commit, checkout and history
//! provenance are supplied by the current request.
use crate::{
    RevRelation, RevSymbol, RevisionGraph, RevisionPathRules, STABLE_ID_VERSION, blob,
    git::{GitRepo, repository_key},
    revision::RevisionDepth,
    revision_navigation::{self, Navigation},
    revision_paths::PathSelectionSummary,
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const MAX_STORED_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXPANDED_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: i64 = 16;

#[derive(Serialize, Deserialize)]
struct TreeFacts {
    files: BTreeMap<String, String>,
    symbols: Vec<RevSymbol>,
    relations: Vec<RevRelation>,
    externals: BTreeSet<String>,
    path_selection: PathSelectionSummary,
    unreadable_sources: Vec<String>,
}

impl TreeFacts {
    fn graph(self, rev: String, tree: String) -> RevisionGraph {
        RevisionGraph {
            rev,
            tree,
            files: self.files,
            symbols: self.symbols,
            relations: self.relations,
            externals: self.externals,
            path_selection: self.path_selection,
            unreadable_sources: self.unreadable_sources,
            ..RevisionGraph::default()
        }
    }
}

pub(crate) fn load(
    db: &Connection,
    repo: &GitRepo,
    revision: &str,
    rules: &RevisionPathRules,
    depth: RevisionDepth,
) -> Result<RevisionGraph> {
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    // Treat the persistent graph cache as optional. A read-only or busy
    // database can still serve a committed graph directly from Git.
    let key = cache_key(repo, &tree, rules, depth).ok();
    if let Some(key) = key
        && let Ok(Some(facts)) = read(db, &key)
    {
        return Ok(facts.graph(commit, tree));
    }

    let graph = build(db, repo, &commit, rules, depth)?;
    let facts = TreeFacts {
        files: graph.files,
        symbols: graph.symbols,
        relations: graph.relations,
        externals: graph.externals,
        path_selection: graph.path_selection,
        unreadable_sources: graph.unreadable_sources,
    };
    if let Some(key) = key {
        let _ = store(db, &key, &facts);
    }
    Ok(facts.graph(commit, tree))
}

/// Read the focused index when present. A cache miss, busy connection or read
/// error falls back to the same graph builder used by committed exports.
pub(crate) fn navigate<T>(
    db: &Connection,
    repo: &GitRepo,
    revision: &str,
    rules: &RevisionPathRules,
    query: impl Fn(&str, &Navigation<'_>) -> Result<T>,
) -> Result<T> {
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    let depth = RevisionDepth::Resolved;
    let bulk_key = cache_key(repo, &tree, rules, depth).ok();
    let key = bulk_key.as_ref().map(|key| {
        address(&[
            b"memora-revision-navigation-v1",
            include_bytes!("revision_navigation.rs"),
            key,
        ])
    });
    if let Some(key) = &key
        && let Ok(Some(result)) = revision_navigation::read(db, key, |index| query(&commit, index))
    {
        return Ok(result);
    }

    let graph = match bulk_key.and_then(|key| read(db, &key).ok().flatten()) {
        Some(facts) => facts.graph(commit.clone(), tree),
        None => build(db, repo, &commit, rules, depth)?,
    };
    let result = query(&commit, &Navigation::Graph(&graph))?;
    if let Some(key) = &key {
        let mut timer = crate::IndexTimer::start();
        let _ = revision_navigation::store(db, key, &graph);
        timer.lap("revision.navigation_store", graph.relations.len());
    }
    Ok(result)
}

fn build(
    db: &Connection,
    repo: &GitRepo,
    commit: &str,
    rules: &RevisionPathRules,
    depth: RevisionDepth,
) -> Result<RevisionGraph> {
    let selected = rules.select(repo, commit)?;
    RevisionGraph::load_selected(repo, commit, Some(db), &selected, depth)
        .or_else(|_| RevisionGraph::load_selected(repo, commit, None, &selected, depth))
}

fn cache_key(
    repo: &GitRepo,
    tree: &str,
    rules: &RevisionPathRules,
    depth: RevisionDepth,
) -> Result<[u8; 32]> {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    let version = VERSION.get_or_init(|| {
        let base = address(&[
            b"memora-committed-graph-zstd-v1",
            &blob::version(),
            STABLE_ID_VERSION.as_bytes(),
            include_bytes!("revision_cache.rs"),
            include_bytes!("revision.rs"),
            include_bytes!("fast.rs"),
            include_bytes!("revision_paths.rs"),
            include_bytes!("../Cargo.toml"),
            include_bytes!("git.rs"),
            include_bytes!("lib.rs"),
            include_bytes!("identity.rs"),
            include_bytes!("resolve.rs"),
            include_bytes!("go.rs"),
            include_bytes!("provenance.rs"),
            include_bytes!("schema.sql"),
        ]);
        let lockfile = include_str!("../../../Cargo.lock");
        let mut inputs = vec![base.as_slice()];
        inputs.extend(lockfile.split("[[package]]").filter_map(|package| {
            let package = package.trim_start();
            ["name = \"ignore\"\n", "name = \"globset\"\n"]
                .iter()
                .any(|name| package.starts_with(name))
                .then_some(package.as_bytes())
        }));
        address(&inputs)
    });
    Ok(address(&[
        version,
        &repository_key(repo.root())?,
        repo.scope()?.as_bytes(),
        tree.as_bytes(),
        rules.fingerprint(),
        depth.cache_tag(),
    ]))
}

fn address(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    *hash.finalize().as_bytes()
}

fn read(db: &Connection, key: &[u8; 32]) -> Result<Option<TreeFacts>> {
    let Some((payload, checksum)) = db
        .query_row(
            "SELECT payload, checksum FROM code_revision_graph WHERE key=? AND length(payload)<=?",
            params![key, MAX_STORED_BYTES as i64],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, [u8; 32]>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    if address(&[key, &payload]) != checksum {
        return Ok(None);
    }
    let Ok(Some(expanded)) = zstd::zstd_safe::get_frame_content_size(&payload) else {
        return Ok(None);
    };
    if expanded > MAX_EXPANDED_BYTES as u64 {
        return Ok(None);
    }
    let decoded = zstd::bulk::decompress(&payload, expanded as usize)?;
    Ok(Some(serde_json::from_slice(&decoded)?))
}

fn store(db: &Connection, key: &[u8; 32], facts: &TreeFacts) -> Result<()> {
    let mut json = BoundedJson(Vec::new());
    serde_json::to_writer(&mut json, facts)?;
    let payload = zstd::bulk::compress(&json.0, 1)?;
    if payload.len() > MAX_STORED_BYTES {
        return Ok(());
    }
    let checksum = address(&[key, &payload]);
    let transaction = db.unchecked_transaction()?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_revision_graph(
            key BLOB NOT NULL UNIQUE, checksum BLOB NOT NULL, payload BLOB NOT NULL
        );",
    )?;
    transaction.execute(
        "INSERT OR REPLACE INTO code_revision_graph(key,checksum,payload) VALUES(?,?,?)",
        params![key, checksum, payload],
    )?;
    transaction.execute(
        "DELETE FROM code_revision_graph WHERE rowid IN (
            SELECT rowid FROM code_revision_graph ORDER BY rowid DESC LIMIT -1 OFFSET ?
        )",
        [MAX_ENTRIES],
    )?;
    transaction.commit()?;
    Ok(())
}

struct BoundedJson(Vec<u8>);

impl std::io::Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_EXPANDED_BYTES - self.0.len() {
            return Err(std::io::Error::other("committed graph exceeds cache limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
