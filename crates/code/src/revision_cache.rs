//! Graph facts for a committed tree and build depth. Commit, checkout and history
//! provenance are supplied by the current request.
use crate::{
    RevRelation, RevSymbol, RevisionGraph, RevisionPathRules, STABLE_ID_VERSION, blob,
    git::{GitRepo, repository_key},
    provenance::Provenance,
    revision::{RevisionDepth, UnresolvedCall},
    revision_navigation::{self, Navigation},
    revision_paths::PathSelectionSummary,
};
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, OnceLock},
};

mod pages;

pub(super) const MAX_STORED_BYTES: usize = 16 * 1024 * 1024;
// Large resolved graphs contain many repeated symbol IDs and relation targets.
// They can fit easily within the compressed-entry budget despite expanding to
// over 64 MiB. Keep the existing disk budget and independently bound expansion.
pub(super) const MAX_EXPANDED_BYTES: usize = 256 * 1024 * 1024;
const MAX_ENTRIES: i64 = 16;

#[derive(Default, Serialize, Deserialize)]
struct TreeFacts {
    files: BTreeMap<String, String>,
    symbols: Vec<RevSymbol>,
    relations: Vec<RevRelation>,
    unresolved_calls: Vec<UnresolvedCall>,
    externals: BTreeSet<String>,
    path_selection: PathSelectionSummary,
    unreadable_sources: Vec<String>,
}

/// Serialize the complete graph facts while interning repeated relation strings.
/// Large graphs often repeat the same stable IDs and resolver labels hundreds
/// of thousands of times. Keep their order and all fields, including exact
/// confidence bits, instead of serializing a JSON object for every relation.
#[derive(Serialize, Deserialize)]
struct PackedFacts<'a> {
    files: Cow<'a, BTreeMap<String, String>>,
    symbols: Cow<'a, [RevSymbol]>,
    relations: Vec<PackedRelation>,
    unresolved_calls: Vec<PackedCall>,
    strings: Vec<Cow<'a, str>>,
    externals: Cow<'a, BTreeSet<String>>,
    path_selection: PathSelectionSummary,
    unreadable_sources: Cow<'a, [String]>,
}

// from, to, kind, line, resolution, confidence bits, provenance, call name,
// call receiver. The versioned cache key guards changes to this layout.
#[derive(Serialize, Deserialize)]
struct PackedRelation(u32, u32, u32, usize, u32, u64, u8, u32, u32);

// from, line, call name, receiver, resolution
#[derive(Serialize, Deserialize)]
struct PackedCall(u32, usize, u32, u32, u32);

// A small string table can refer to the same long string many times. Bound the
// relation allocation as well as the compressed and expanded payloads.
struct RelationBudget(usize);

impl RelationBudget {
    fn rows(&mut self, count: usize) -> Result<()> {
        self.debit(
            count
                .checked_mul(std::mem::size_of::<RevRelation>())
                .context("committed graph relation limit")?,
        )
    }

    fn debit(&mut self, bytes: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .context("committed graph relation string limit")?;
        Ok(())
    }
}

impl<'a> PackedFacts<'a> {
    fn pack(facts: &'a TreeFacts) -> Result<Self> {
        Self::pack_parts(
            facts,
            &facts.symbols,
            &facts.relations,
            &facts.unresolved_calls,
            &mut RelationBudget(MAX_EXPANDED_BYTES),
        )
    }

    fn pack_parts(
        facts: &'a TreeFacts,
        symbols: &'a [RevSymbol],
        relations: &'a [RevRelation],
        calls: &'a [UnresolvedCall],
        budget: &mut RelationBudget,
    ) -> Result<Self> {
        budget.rows(relations.len() + calls.len())?;
        // Reject an over-budget logical graph before allocating the packed
        // edge vector and string table. Unpack enforces the identical bounds.
        for relation in relations {
            for value in [
                &relation.from_id,
                &relation.to_id,
                &relation.kind,
                &relation.resolution,
                &relation.call_name,
                &relation.call_receiver,
            ] {
                budget.debit(value.len())?;
            }
        }
        for call in calls {
            for value in [&call.from_id, &call.name, &call.receiver, &call.resolution] {
                budget.debit(value.len())?;
            }
        }
        let mut strings = Vec::new();
        let mut ids = HashMap::new();
        let mut intern = |value: &'a str| -> Result<u32> {
            let next = u32::try_from(strings.len()).context("committed graph string limit")?;
            Ok(*ids.entry(value).or_insert_with(|| {
                strings.push(Cow::Borrowed(value));
                next
            }))
        };
        let relations = relations
            .iter()
            .map(|relation| {
                Ok(PackedRelation(
                    intern(&relation.from_id)?,
                    intern(&relation.to_id)?,
                    intern(&relation.kind)?,
                    relation.line,
                    intern(&relation.resolution)?,
                    relation.confidence.to_bits(),
                    match relation.provenance {
                        Provenance::Extracted => 0,
                        Provenance::Inferred => 1,
                        Provenance::Ambiguous => 2,
                    },
                    intern(&relation.call_name)?,
                    intern(&relation.call_receiver)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let unresolved_calls = calls
            .iter()
            .map(|call| {
                Ok(PackedCall(
                    intern(&call.from_id)?,
                    call.line,
                    intern(&call.name)?,
                    intern(&call.receiver)?,
                    intern(&call.resolution)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            files: Cow::Borrowed(&facts.files),
            symbols: Cow::Borrowed(symbols),
            relations,
            unresolved_calls,
            strings,
            externals: Cow::Borrowed(&facts.externals),
            path_selection: facts.path_selection,
            unreadable_sources: Cow::Borrowed(&facts.unreadable_sources),
        })
    }

    fn unpack(self) -> Result<TreeFacts> {
        self.unpack_with_budget(&mut RelationBudget(MAX_EXPANDED_BYTES))
    }

    fn unpack_with_budget(self, budget: &mut RelationBudget) -> Result<TreeFacts> {
        budget.rows(self.relations.len() + self.unresolved_calls.len())?;
        let mut string = |id: u32| -> Result<String> {
            let value = self
                .strings
                .get(id as usize)
                .context("invalid committed graph string ID")?;
            budget.debit(value.len())?;
            Ok(value.to_string())
        };
        let relations = self
            .relations
            .into_iter()
            .map(
                |PackedRelation(
                    from,
                    to,
                    kind,
                    line,
                    resolution,
                    confidence,
                    provenance,
                    name,
                    receiver,
                )| {
                    Ok(RevRelation {
                        from_id: string(from)?,
                        to_id: string(to)?,
                        kind: string(kind)?,
                        line,
                        resolution: string(resolution)?,
                        confidence: f64::from_bits(confidence),
                        provenance: match provenance {
                            0 => Provenance::Extracted,
                            1 => Provenance::Inferred,
                            2 => Provenance::Ambiguous,
                            _ => return Err(anyhow!("invalid committed graph provenance")),
                        },
                        call_name: string(name)?,
                        call_receiver: string(receiver)?,
                    })
                },
            )
            .collect::<Result<Vec<_>>>()?;
        let mut shared_strings = HashMap::<u32, Arc<str>>::new();
        let mut shared = |id: u32| -> Result<Arc<str>> {
            let value = self
                .strings
                .get(id as usize)
                .context("invalid committed call string ID")?;
            budget.debit(value.len())?;
            Ok(shared_strings
                .entry(id)
                .or_insert_with(|| Arc::from(value.as_ref()))
                .clone())
        };
        let unresolved_calls = self
            .unresolved_calls
            .into_iter()
            .map(|PackedCall(from, line, name, receiver, resolution)| {
                Ok(UnresolvedCall {
                    from_id: shared(from)?,
                    line,
                    name: shared(name)?,
                    receiver: shared(receiver)?,
                    resolution: shared(resolution)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(TreeFacts {
            files: self.files.into_owned(),
            symbols: self.symbols.into_owned(),
            relations,
            unresolved_calls,
            externals: self.externals.into_owned(),
            path_selection: self.path_selection,
            unreadable_sources: self.unreadable_sources.into_owned(),
        })
    }
}

impl TreeFacts {
    fn graph(self, rev: String, tree: String) -> RevisionGraph {
        RevisionGraph {
            rev,
            tree,
            files: self.files,
            symbols: self.symbols,
            relations: self.relations,
            unresolved_calls: self.unresolved_calls,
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
    let mut timer = crate::IndexTimer::start();
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    // Treat the persistent graph cache as optional. A read-only or busy
    // database can still serve a committed graph directly from Git.
    let key = cache_key(repo, &tree, rules, depth).ok();
    timer.lap("revision.cache.key", 1);
    if let Some(key) = key
        && let Ok(Some(facts)) = read(db, &key)
    {
        timer.record("revision.cache.lookup", "hit", facts.relations.len(), 0);
        return Ok(facts.graph(commit, tree));
    }

    timer.record("revision.cache.lookup", "miss", 0, 0);
    let graph = build(db, repo, &commit, rules, depth)?;
    timer.lap("revision.cache.build", graph.relations.len());
    let facts = TreeFacts {
        files: graph.files,
        symbols: graph.symbols,
        relations: graph.relations,
        unresolved_calls: graph.unresolved_calls,
        externals: graph.externals,
        path_selection: graph.path_selection,
        unreadable_sources: graph.unreadable_sources,
    };
    if let Some(key) = key {
        let _ = store(db, &key, &facts);
    }
    Ok(facts.graph(commit, tree))
}

/// Semantic diff historically indexes every non-vendored committed source and
/// resolution manifest, including tracked paths excluded by graph policy files.
/// Reuse an existing resolved tree only when its selected inventory is exactly
/// the same. Never warm an unnecessary cache entry or substitute filtered facts.
pub(crate) fn read_for_diff(
    db: &Connection,
    repo: &GitRepo,
    revision: &str,
) -> Result<Option<RevisionGraph>> {
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    let rules = RevisionPathRules::default();
    let key = cache_key(repo, &tree, &rules, RevisionDepth::Resolved)?;
    let Some(facts) = read(db, &key)? else {
        return Ok(None);
    };
    let selected = rules.select(repo, &commit)?;
    let source = repo.source_files(&commit)?;
    let manifests = repo.regular_tree_paths(&commit, |path| {
        crate::git::is_resolution_manifest(std::path::Path::new(path))
            && !crate::git::skip_revision_path(path)
    })?;
    if selected.source != source || selected.manifests != manifests {
        return Ok(None);
    }
    Ok(Some(facts.graph(commit, tree)))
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

    // A navigation-first session should also warm subsequent exports.
    // Pin to the resolved commit even if the original ref moves meanwhile.
    let graph = load(db, repo, &commit, rules, depth)?;
    let result = query(&commit, &Navigation::Graph(&graph))?;
    if let Some(key) = &key {
        let _ = revision_navigation::store(db, key, &graph);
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
    RevisionGraph::load_selected_for_cache(repo, commit, Some(db), &selected, depth)
        .or_else(|_| RevisionGraph::load_selected_for_cache(repo, commit, None, &selected, depth))
}

pub(crate) fn cache_key(
    repo: &GitRepo,
    tree: &str,
    rules: &RevisionPathRules,
    depth: RevisionDepth,
) -> Result<[u8; 32]> {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    let version = VERSION.get_or_init(|| {
        let base = address(&[
            b"memora-committed-graph-zstd-v2",
            &blob::version(),
            STABLE_ID_VERSION.as_bytes(),
            include_bytes!("revision_cache.rs"),
            include_bytes!("revision_cache/pages.rs"),
            include_bytes!("revision.rs"),
            include_bytes!("revision/raw_audit.rs"),
            include_bytes!("revision/batched.rs"),
            include_bytes!("revision/projection.rs"),
            include_bytes!("revision_reuse.rs"),
            include_bytes!("fast.rs"),
            include_bytes!("revision_paths.rs"),
            include_bytes!("../Cargo.toml"),
            include_bytes!("git.rs"),
            include_bytes!("lib.rs"),
            include_bytes!("identity.rs"),
            include_bytes!("resolve.rs"),
            include_bytes!("graph.rs"),
            include_bytes!("relations.rs"),
            include_bytes!("relations/clones.rs"),
            include_bytes!("similarity.rs"),
            include_bytes!("similarity/incremental.rs"),
            include_bytes!("similarity/index.rs"),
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

fn payload(db: &Connection, key: &[u8; 32]) -> Result<Option<Vec<u8>>> {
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
    Ok(Some(payload))
}

fn read(db: &Connection, key: &[u8; 32]) -> Result<Option<TreeFacts>> {
    let mut timer = crate::IndexTimer::start();
    let Some(payload) = payload(db, key)? else {
        return Ok(None);
    };
    timer.record("revision.cache.read", "compressed", 1, payload.len());
    if let Some(header) = payload.strip_prefix(pages::MAGIC) {
        let facts = pages::read(db, key, header)?;
        timer.lap("revision.cache.pages", facts.relations.len());
        return Ok(Some(facts));
    }
    decode_facts(&payload, Some(&mut timer))
}

fn decode_facts(
    payload: &[u8],
    mut timer: Option<&mut crate::IndexTimer>,
) -> Result<Option<TreeFacts>> {
    let Ok(Some(expanded)) = zstd::zstd_safe::get_frame_content_size(payload) else {
        return Ok(None);
    };
    if expanded > MAX_EXPANDED_BYTES as u64 {
        return Ok(None);
    }
    let decoded = zstd::bulk::decompress(payload, expanded as usize)?;
    if let Some(timer) = &mut timer {
        timer.record("revision.cache.decompress", "packed", 1, decoded.len());
    }
    let packed: PackedFacts<'_> = serde_json::from_slice(&decoded)?;
    if let Some(timer) = &mut timer {
        timer.lap("revision.cache.decode", packed.relations.len());
    }
    let facts = packed.unpack()?;
    if let Some(timer) = &mut timer {
        timer.lap("revision.cache.unpack", facts.relations.len());
    }
    Ok(Some(facts))
}

fn encode_facts(
    facts: &TreeFacts,
    mut timer: Option<&mut crate::IndexTimer>,
) -> Result<Option<Vec<u8>>> {
    let packed = PackedFacts::pack(facts)?;
    if let Some(timer) = &mut timer {
        timer.lap("revision.cache.pack", packed.relations.len());
    }
    let mut json = BoundedJson::<MAX_EXPANDED_BYTES>(Vec::new());
    serde_json::to_writer(&mut json, &packed)?;
    if let Some(timer) = &mut timer {
        timer.record(
            "revision.cache.encode",
            "packed",
            facts.relations.len(),
            json.0.len(),
        );
    }
    let payload = zstd::bulk::compress(&json.0, 1)?;
    if let Some(timer) = &mut timer {
        timer.record(
            "revision.cache.compress",
            "packed",
            facts.relations.len(),
            payload.len(),
        );
    }
    Ok((payload.len() <= MAX_STORED_BYTES).then_some(payload))
}

/// A source projection uses the same bounded, ordered relation representation
/// as a complete revision cache entry. It contains only unresolved raw facts.
pub(super) fn encode_source(graph: RevisionGraph) -> Result<Option<Vec<u8>>> {
    let facts = TreeFacts {
        files: graph.files,
        symbols: graph.symbols,
        relations: graph.relations,
        unresolved_calls: graph.unresolved_calls,
        externals: graph.externals,
        path_selection: graph.path_selection,
        unreadable_sources: graph.unreadable_sources,
    };
    encode_facts(&facts, None)
}

pub(super) fn decode_source(payload: &[u8]) -> Result<Option<RevisionGraph>> {
    Ok(decode_facts(payload, None)?.map(|facts| facts.graph(String::new(), String::new())))
}

fn store(db: &Connection, key: &[u8; 32], facts: &TreeFacts) -> Result<()> {
    let mut timer = crate::IndexTimer::start();
    let (payload, pages) = if facts.relations.len() + facts.unresolved_calls.len() > 100_000
        || facts.symbols.len() > 32_768
    {
        pages::encode(facts)?
    } else {
        let Some(bytes) = encode_facts(facts, Some(&mut timer))? else {
            return Ok(());
        };
        (bytes, Vec::new())
    };
    let size = payload.len() + pages.iter().map(Vec::len).sum::<usize>();
    store_entry(db, key, &payload, &pages)?;
    timer.record(
        "revision.cache.write",
        if pages.is_empty() { "packed" } else { "paged" },
        facts.relations.len(),
        size,
    );
    Ok(())
}

fn store_entry(db: &Connection, key: &[u8; 32], payload: &[u8], pages: &[Vec<u8>]) -> Result<()> {
    let checksum = address(&[key, payload]);
    let transaction = db.unchecked_transaction()?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_revision_graph(
            key BLOB NOT NULL UNIQUE, checksum BLOB NOT NULL, payload BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS code_revision_graph_page(
            key BLOB NOT NULL,part INTEGER NOT NULL,payload BLOB NOT NULL,PRIMARY KEY(key,part)
        ) WITHOUT ROWID;",
    )?;
    transaction.execute("DELETE FROM code_revision_graph_page WHERE key=?", [key])?;
    for (i, page) in pages.iter().enumerate() {
        transaction
            .prepare_cached("INSERT INTO code_revision_graph_page VALUES(?,?,?)")?
            .execute(params![key, i as i64, page])?;
    }
    transaction.execute(
        "INSERT OR REPLACE INTO code_revision_graph(key,checksum,payload) VALUES(?,?,?)",
        params![key, checksum, payload],
    )?;
    // Keep the same total payload budget, including the new child rows.
    transaction.execute(
        "DELETE FROM code_revision_graph WHERE rowid IN (
            SELECT id FROM (SELECT g.rowid AS id, row_number() OVER w AS pos,
                sum(length(g.payload)+coalesce(p.bytes,0)) OVER w AS used
                FROM code_revision_graph g LEFT JOIN (
                    SELECT key,sum(length(payload)) AS bytes FROM code_revision_graph_page GROUP BY key
                ) p USING(key) WINDOW w AS (ORDER BY g.rowid DESC))
            WHERE pos>? OR used>?
        )",
        params![MAX_ENTRIES, MAX_ENTRIES * MAX_STORED_BYTES as i64],
    )?;
    transaction.execute("DELETE FROM code_revision_graph_page WHERE key NOT IN (SELECT key FROM code_revision_graph)",[])?;
    transaction.commit()?;
    Ok(())
}

// A diff side is independent of graph policy files. Namespace it separately
// even when it shares a tree with a filtered export.
pub(crate) fn diff_key(repo: &GitRepo, commit: &str) -> Result<[u8; 32]> {
    let tree = repo.tree_id(commit)?;
    let key = cache_key(
        repo,
        &tree,
        &RevisionPathRules::default(),
        RevisionDepth::Resolved,
    )?;
    Ok(address(&[b"diff-side-v1", &key, include_bytes!("diff.rs")]))
}

pub(crate) fn read_diff(db: &Connection, key: &[u8; 32]) -> Result<Option<crate::diff::DiffFacts>> {
    let Some(bytes) = payload(db, key)? else {
        return Ok(None);
    };
    let Some(len) = zstd::zstd_safe::get_frame_content_size(&bytes)
        .ok()
        .flatten()
    else {
        return Ok(None);
    };
    if len > MAX_EXPANDED_BYTES as u64 {
        return Ok(None);
    }
    let json = zstd::bulk::decompress(&bytes, len as usize)?;
    Ok(Some(serde_json::from_slice(&json)?))
}

pub(crate) fn store_diff(
    db: &Connection,
    key: &[u8; 32],
    side: &crate::diff::DiffFacts,
) -> Result<()> {
    let mut json = BoundedJson::<MAX_EXPANDED_BYTES>(Vec::new());
    serde_json::to_writer(&mut json, side)?;
    let bytes = zstd::bulk::compress(&json.0, 1)?;
    if bytes.len() <= MAX_STORED_BYTES {
        store_entry(db, key, &bytes, &[])?;
    }
    Ok(())
}

struct BoundedJson<const LIMIT: usize>(Vec<u8>);

impl<const LIMIT: usize> std::io::Write for BoundedJson<LIMIT> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > LIMIT - self.0.len() {
            return Err(std::io::Error::other("committed graph exceeds cache limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn facts() -> TreeFacts {
        let mut relations = Vec::new();
        for (line, confidence, provenance) in [
            (3, 0.95, Provenance::Extracted),
            (
                8,
                f64::from_bits(0x3fef_0000_0000_0001),
                Provenance::Inferred,
            ),
            (8, -0.0, Provenance::Ambiguous),
        ] {
            relations.push(RevRelation {
                from_id: "lib.rs#甲".into(),
                to_id: "external:β".into(),
                kind: "CALLS".into(),
                line,
                resolution: "receiver_type".into(),
                confidence,
                provenance,
                call_name: "β".into(),
                call_receiver: String::new(),
            });
        }
        TreeFacts {
            files: BTreeMap::from([("lib.rs".into(), "digest".into())]),
            symbols: vec![RevSymbol {
                id: "lib.rs#甲".into(),
                path: "lib.rs".into(),
                name: "甲".into(),
                qualified: "lib::甲".into(),
                kind: "function".into(),
                start: 1,
                end: 8,
                signature: "fn 甲()".into(),
                body_hash: "body".into(),
                is_test: false,
                language: "rust".into(),
            }],
            relations,
            unresolved_calls: vec![UnresolvedCall {
                from_id: "lib.rs#甲".into(),
                line: 5,
                resolution: "unresolved".into(),
                name: "β".into(),
                receiver: "x".into(),
            }],
            externals: BTreeSet::from(["external:β".into()]),
            path_selection: PathSelectionSummary {
                selected_source_files: 2,
                excluded_source_files: 1,
            },
            unreadable_sources: vec!["missing.rs".into()],
        }
    }

    #[test]
    fn packed_cache_preserves_graph_facts_and_confidence_bits() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let key = [42; 32];
        let original = facts();
        store(&db, &key, &original)?;
        let decoded = read(&db, &key)?.expect("packed cache hit");
        assert_eq!(
            serde_json::to_value(&original)?,
            serde_json::to_value(&decoded)?
        );
        for (before, after) in original.relations.iter().zip(&decoded.relations) {
            assert_eq!(before.confidence.to_bits(), after.confidence.to_bits());
        }
        db.execute("UPDATE code_revision_graph SET checksum=randomblob(32)", [])?;
        assert!(read(&db, &key)?.is_none());
        Ok(())
    }

    #[test]
    fn paged_graph_is_atomic_checked_and_evicted_with_its_parent() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let key = [41; 32];
        let mut original = facts();
        original.relations = original
            .relations
            .iter()
            .cycle()
            .take(17000)
            .cloned()
            .collect();
        let (header, parts) = pages::encode(&original)?;
        assert!(parts.len() >= 5);
        store_entry(&db, &key, &header, &parts)?;
        let loaded = read(&db, &key)?.unwrap();
        assert_eq!(serde_json::to_vec(&original)?, serde_json::to_vec(&loaded)?);
        assert_eq!(
            loaded.relations[16384].confidence.to_bits(),
            original.relations[16384].confidence.to_bits()
        );
        db.execute_batch("CREATE TRIGGER fail_page BEFORE INSERT ON code_revision_graph_page WHEN NEW.part=2 BEGIN SELECT RAISE(ABORT,'test'); END;")?;
        assert!(store_entry(&db, &key, &header, &parts).is_err());
        assert!(read(&db, &key)?.is_some());
        db.execute_batch("DROP TRIGGER fail_page; UPDATE code_revision_graph_page SET payload=zeroblob(12) WHERE part=2;")?;
        assert!(read(&db, &key).is_err());
        store_entry(&db, &key, &header, &parts)?;
        db.execute("DELETE FROM code_revision_graph_page WHERE part=3", [])?;
        assert!(read(&db, &key).is_err());
        for i in 0..MAX_ENTRIES {
            store(&db, &[i as u8; 32], &facts())?;
        }
        assert!(read(&db, &key)?.is_none());
        assert_eq!(
            db.query_row("SELECT count(*) FROM code_revision_graph_page", [], |row| {
                row.get::<_, i64>(0)
            })?,
            0
        );
        Ok(())
    }

    #[test]
    fn malformed_packed_records_and_legacy_payloads_are_rejected() -> Result<()> {
        let original = facts();
        let mut bad_string = PackedFacts::pack(&original)?;
        bad_string.relations[0].0 = u32::MAX;
        assert!(bad_string.unpack().is_err());
        let mut bad_provenance = PackedFacts::pack(&original)?;
        bad_provenance.relations[0].6 = 255;
        assert!(bad_provenance.unpack().is_err());
        // Old cache payloads have field-named relations and lack a string table.
        let legacy = serde_json::to_vec(&original)?;
        assert!(serde_json::from_slice::<PackedFacts<'_>>(&legacy).is_err());
        Ok(())
    }

    #[test]
    fn expanded_cache_writer_rejects_overflow_without_growing() {
        let mut writer = BoundedJson::<4>(Vec::new());
        writer.write_all(b"1234").unwrap();
        assert!(writer.write_all(b"5").is_err());
        assert_eq!(writer.0, b"1234");
    }

    #[test]
    fn repeated_string_references_are_bounded() {
        assert!(RelationBudget(MAX_EXPANDED_BYTES).rows(usize::MAX).is_err());
        let mut budget = RelationBudget(6);
        budget.debit(3).unwrap();
        budget.debit(3).unwrap();
        assert!(budget.debit(1).is_err());
    }
}
