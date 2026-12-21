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
use anyhow::{Context, Result, anyhow, ensure};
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
const PACKED_MAGIC: &[u8; 8] = b"MCGFACT3";
const PACKED_PREFIX: usize = PACKED_MAGIC.len() + 8;
const RELATION_BYTES: usize = 41;
const CALL_BYTES: usize = 24;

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
struct PackedFacts<'a> {
    metadata: PackedMetadata<'a>,
    relations: Cow<'a, [u8]>,
    unresolved_calls: Cow<'a, [u8]>,
}

#[derive(Serialize, Deserialize)]
struct PackedMetadata<'a> {
    files: Cow<'a, BTreeMap<String, String>>,
    symbols: Cow<'a, [RevSymbol]>,
    strings: Vec<Cow<'a, str>>,
    externals: Cow<'a, BTreeSet<String>>,
    path_selection: PathSelectionSummary,
    unreadable_sources: Cow<'a, [String]>,
}

// from, to, kind, line, resolution, confidence bits, provenance, call name,
// call receiver. The versioned cache key guards changes to this layout.
struct PackedRelation(u32, u32, u32, usize, u32, u64, u8, u32, u32);

// from, line, call name, receiver, resolution
struct PackedCall(u32, usize, u32, u32, u32);

// Fields are fixed-width little-endian integers. In particular line numbers
// and confidence bits have eight bytes regardless of the host architecture.
fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

impl PackedRelation {
    fn bytes(&self) -> [u8; RELATION_BYTES] {
        let mut row = [0; RELATION_BYTES];
        for (slot, value) in row[..24]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([self.0, self.1, self.2, self.4, self.7, self.8])
        {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        row[24..32].copy_from_slice(&(self.3 as u64).to_le_bytes());
        row[32..40].copy_from_slice(&self.5.to_le_bytes());
        row[40] = self.6;
        row
    }

    fn from_bytes(row: &[u8; RELATION_BYTES]) -> Result<Self> {
        Ok(Self(
            read_u32(row, 0),
            read_u32(row, 4),
            read_u32(row, 8),
            usize::try_from(read_u64(row, 24))?,
            read_u32(row, 12),
            read_u64(row, 32),
            row[40],
            read_u32(row, 16),
            read_u32(row, 20),
        ))
    }
}

impl PackedCall {
    fn bytes(&self) -> [u8; CALL_BYTES] {
        let mut row = [0; CALL_BYTES];
        for (slot, value) in row[..16]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([self.0, self.2, self.3, self.4])
        {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        row[16..24].copy_from_slice(&(self.1 as u64).to_le_bytes());
        row
    }

    fn from_bytes(row: &[u8; CALL_BYTES]) -> Result<Self> {
        Ok(Self(
            read_u32(row, 0),
            usize::try_from(read_u64(row, 16))?,
            read_u32(row, 4),
            read_u32(row, 8),
            read_u32(row, 12),
        ))
    }
}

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
    fn relation_count(&self) -> usize {
        self.relations.len() / RELATION_BYTES
    }

    fn call_count(&self) -> usize {
        self.unresolved_calls.len() / CALL_BYTES
    }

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
        let mut strings = Vec::with_capacity(symbols.len());
        let mut ids = HashMap::with_capacity(symbols.len());
        // Sites are emitted in parser order, usually in runs belonging to
        // one symbol with the same relation kind or resolution. Reuse each
        // field's last interned value without hashing the string again.
        let mut intern = |value: &'a str, last: &mut Option<(&'a str, u32)>| -> Result<u32> {
            if let Some((previous, id)) = *last
                && previous == value
            {
                return Ok(id);
            }
            let next = u32::try_from(strings.len()).context("committed graph string limit")?;
            let id = *ids.entry(value).or_insert_with(|| {
                strings.push(Cow::Borrowed(value));
                next
            });
            *last = Some((value, id));
            Ok(id)
        };
        let (mut from, mut to, mut kind, mut resolution, mut name, mut receiver) =
            (None, None, None, None, None, None);
        let mut packed_relations = Vec::with_capacity(relations.len() * RELATION_BYTES);
        for relation in relations {
            packed_relations.extend_from_slice(
                &PackedRelation(
                    intern(&relation.from_id, &mut from)?,
                    intern(&relation.to_id, &mut to)?,
                    intern(&relation.kind, &mut kind)?,
                    relation.line,
                    intern(&relation.resolution, &mut resolution)?,
                    relation.confidence.to_bits(),
                    match relation.provenance {
                        Provenance::Extracted => 0,
                        Provenance::Inferred => 1,
                        Provenance::Ambiguous => 2,
                    },
                    intern(&relation.call_name, &mut name)?,
                    intern(&relation.call_receiver, &mut receiver)?,
                )
                .bytes(),
            );
        }
        let mut unresolved_calls = Vec::with_capacity(calls.len() * CALL_BYTES);
        for call in calls {
            unresolved_calls.extend_from_slice(
                &PackedCall(
                    intern(&call.from_id, &mut from)?,
                    call.line,
                    intern(&call.name, &mut name)?,
                    intern(&call.receiver, &mut receiver)?,
                    intern(&call.resolution, &mut resolution)?,
                )
                .bytes(),
            );
        }
        Ok(Self {
            metadata: PackedMetadata {
                files: Cow::Borrowed(&facts.files),
                symbols: Cow::Borrowed(symbols),
                strings,
                externals: Cow::Borrowed(&facts.externals),
                path_selection: facts.path_selection,
                unreadable_sources: Cow::Borrowed(&facts.unreadable_sources),
            },
            relations: Cow::Owned(packed_relations),
            unresolved_calls: Cow::Owned(unresolved_calls),
        })
    }

    /// Only metadata still needs variable-width JSON. Write the millions of
    /// already-interned numeric fields directly, avoiding decimal formatting
    /// and a second text parser during cache reads.
    fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = BoundedJson::<MAX_EXPANDED_BYTES>(Vec::new());
        self.encode_into(&mut bytes)?;
        Ok(bytes.0)
    }

    fn encode_into<const LIMIT: usize>(&self, bytes: &mut BoundedJson<LIMIT>) -> Result<()> {
        let relations = u32::try_from(self.relation_count())?;
        let calls = u32::try_from(self.call_count())?;
        let (_, records) = Self::record_bytes(relations, calls)?;
        bytes.0.clear();
        bytes.0.extend_from_slice(PACKED_MAGIC);
        bytes.0.extend_from_slice(&relations.to_le_bytes());
        bytes.0.extend_from_slice(&calls.to_le_bytes());
        serde_json::to_writer(&mut *bytes, &self.metadata)?;
        ensure!(
            records <= LIMIT - bytes.0.len(),
            "committed graph exceeds cache limit"
        );
        bytes.0.reserve_exact(records);
        bytes.0.extend_from_slice(&self.relations);
        bytes.0.extend_from_slice(&self.unresolved_calls);
        Ok(())
    }

    fn record_bytes(relations: u32, calls: u32) -> Result<(usize, usize)> {
        let relation_bytes = (relations as usize)
            .checked_mul(RELATION_BYTES)
            .context("committed graph relation limit")?;
        let call_bytes = (calls as usize)
            .checked_mul(CALL_BYTES)
            .context("committed graph call limit")?;
        let records = relation_bytes
            .checked_add(call_bytes)
            .context("committed graph record limit")?;
        Ok((relation_bytes, records))
    }

    fn decode(bytes: &'a [u8]) -> Result<Self> {
        ensure!(
            bytes.len() >= PACKED_PREFIX && bytes.starts_with(PACKED_MAGIC),
            "invalid committed graph format"
        );
        let relations = read_u32(bytes, PACKED_MAGIC.len());
        let calls = read_u32(bytes, PACKED_MAGIC.len() + 4);
        let count = (relations as usize)
            .checked_add(calls as usize)
            .context("committed graph record limit")?;
        RelationBudget(MAX_EXPANDED_BYTES).rows(count)?;
        let (relation_bytes, records) = Self::record_bytes(relations, calls)?;
        let metadata_end = bytes
            .len()
            .checked_sub(records)
            .filter(|end| *end >= PACKED_PREFIX)
            .context("invalid committed graph record length")?;
        let metadata = serde_json::from_slice(&bytes[PACKED_PREFIX..metadata_end])?;
        let (relations, calls) = bytes[metadata_end..].split_at(relation_bytes);
        Ok(Self {
            metadata,
            relations: Cow::Borrowed(relations),
            unresolved_calls: Cow::Borrowed(calls),
        })
    }

    fn unpack(self) -> Result<TreeFacts> {
        self.unpack_with_budget(&mut RelationBudget(MAX_EXPANDED_BYTES))
    }

    fn unpack_with_budget(self, budget: &mut RelationBudget) -> Result<TreeFacts> {
        budget.rows(self.relation_count() + self.call_count())?;
        let mut string = |id: u32| -> Result<String> {
            let value = self
                .metadata
                .strings
                .get(id as usize)
                .context("invalid committed graph string ID")?;
            budget.debit(value.len())?;
            Ok(value.to_string())
        };
        let relations = self
            .relations
            .as_chunks::<RELATION_BYTES>()
            .0
            .iter()
            .map(|row| {
                let PackedRelation(
                    from,
                    to,
                    kind,
                    line,
                    resolution,
                    confidence,
                    provenance,
                    name,
                    receiver,
                ) = PackedRelation::from_bytes(row)?;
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
            })
            .collect::<Result<Vec<_>>>()?;
        let mut shared_strings = HashMap::<u32, Arc<str>>::new();
        let mut shared = |id: u32| -> Result<Arc<str>> {
            let value = self
                .metadata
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
            .as_chunks::<CALL_BYTES>()
            .0
            .iter()
            .map(|row| {
                let PackedCall(from, line, name, receiver, resolution) =
                    PackedCall::from_bytes(row)?;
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
            files: self.metadata.files.into_owned(),
            symbols: self.metadata.symbols.into_owned(),
            relations,
            unresolved_calls,
            externals: self.metadata.externals.into_owned(),
            path_selection: self.metadata.path_selection,
            unreadable_sources: self.metadata.unreadable_sources.into_owned(),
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
    load_projected(db, repo, revision, rules, depth, None)
}

// Studio joins against files and symbols. Impact also displays external
// endpoints (including routes), but cannot navigate unresolved placeholders.
pub(crate) fn studio_edge(r: &RevRelation) -> bool {
    !r.to_id.starts_with("unresolved:") && !r.to_id.starts_with("external:")
}

fn project_page(page: &mut TreeFacts, keep: fn(&RevRelation) -> bool) {
    page.unresolved_calls = Vec::new();
    page.externals.clear();
    page.relations.retain(keep);
    page.relations.shrink_to_fit();
}

pub(crate) fn load_projected(
    db: &Connection,
    repo: &GitRepo,
    revision: &str,
    rules: &RevisionPathRules,
    depth: RevisionDepth,
    keep: Option<fn(&RevRelation) -> bool>,
) -> Result<RevisionGraph> {
    let project = |page: &mut TreeFacts| {
        if let Some(keep) = keep {
            project_page(page, keep)
        }
    };
    let mut timer = crate::IndexTimer::start();
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    // Treat the persistent graph cache as optional. A read-only or busy
    // database can still serve a committed graph directly from Git.
    let key = cache_key(repo, &tree, rules, depth).ok();
    timer.lap("revision.cache.key", 1);
    if let Some(key) = key
        && let Ok(Some(facts)) = read(db, &key, project)
    {
        timer.record("revision.cache.lookup", "hit", facts.relations.len(), 0);
        return Ok(facts.graph(commit, tree));
    }

    timer.record("revision.cache.lookup", "miss", 0, 0);
    let (mut graph, mut sites) = build(db, repo, &commit, rules, depth)?;
    if keep.is_none()
        && let Some(rows) = sites.take()
    {
        rows.materialize(&mut graph);
    }
    timer.lap(
        "revision.cache.build",
        graph.relations.len() + sites.as_ref().map_or(0, |s| s.count),
    );
    let mut facts = TreeFacts {
        files: graph.files,
        symbols: graph.symbols,
        relations: graph.relations,
        unresolved_calls: graph.unresolved_calls,
        externals: graph.externals,
        path_selection: graph.path_selection,
        unreadable_sources: graph.unreadable_sources,
    };
    if let (Some(sites), Some(keep)) = (sites, keep) {
        let retained = store_projected(db, key.as_ref(), &facts, sites, keep);
        project(&mut facts);
        debug_assert!(facts.relations.is_empty());
        facts.relations = retained;
    } else {
        // Always publish complete facts before projecting a cold build.
        if let Some(key) = key {
            let _ = store(db, &key, &facts);
        }
        project(&mut facts);
    }
    Ok(facts.graph(commit, tree))
}

fn store_projected(
    db: &Connection,
    key: Option<&[u8; 32]>,
    facts: &TreeFacts,
    mut sites: crate::revision::ResolvedSites,
    keep: fn(&RevRelation) -> bool,
) -> Vec<RevRelation> {
    let mut timer = crate::IndexTimer::start();
    let mut retained = Vec::new();
    if let Some(key) = key {
        let stream = pages::Stream {
            sites: &mut sites,
            keep,
            retained: &mut retained,
        };
        if let Ok((header, parts)) = pages::encode(facts, Some(stream))
            && store_entry(db, key, &header, &parts).is_ok()
        {
            timer.record(
                "revision.cache.write",
                "paged",
                sites.count,
                header.len() + parts.iter().map(Vec::len).sum::<usize>(),
            );
        }
    }
    // No key or an early page failure leaves the rest of the iterator live.
    retained.extend(sites.rows.filter(keep));
    retained
}

/// Semantic diff historically indexes every non-vendored committed source and
/// resolution manifest, including tracked paths excluded by graph policy files.
/// Reuse an existing resolved tree only when its selected inventory is exactly
/// the same. Never warm an unnecessary cache entry or substitute filtered facts.
pub(crate) fn read_for_diff(
    db: &Connection,
    repo: &GitRepo,
    revision: &str,
) -> Result<Option<crate::diff::DiffFacts>> {
    let commit = repo.resolve(revision)?;
    let tree = repo.tree_id(&commit)?;
    let rules = RevisionPathRules::default();
    let key = cache_key(repo, &tree, &rules, RevisionDepth::Resolved)?;
    let mut side = crate::diff::DiffFacts::default();
    let Some(facts) = read(db, &key, |page| {
        side.add_relations(&page.relations);
        page.relations = Vec::new();
        page.unresolved_calls = Vec::new();
    })?
    else {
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
    side.symbols = facts.symbols;
    Ok(Some(side))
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
) -> Result<(RevisionGraph, Option<crate::revision::ResolvedSites>)> {
    let selected = rules.select(repo, commit)?;
    RevisionGraph::prepare_selected(repo, commit, Some(db), &selected, depth)
        .or_else(|_| RevisionGraph::prepare_selected(repo, commit, None, &selected, depth))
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
            b"memora-committed-graph-zstd-v3",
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

fn read(
    db: &Connection,
    key: &[u8; 32],
    mut project: impl FnMut(&mut TreeFacts),
) -> Result<Option<TreeFacts>> {
    let mut timer = crate::IndexTimer::start();
    let Some(payload) = payload(db, key)? else {
        return Ok(None);
    };
    timer.record("revision.cache.read", "compressed", 1, payload.len());
    if let Some(header) = payload.strip_prefix(pages::MAGIC) {
        let facts = pages::read(db, key, header, project)?;
        timer.lap("revision.cache.pages", facts.relations.len());
        return Ok(Some(facts));
    }
    let mut facts = decode_facts(&payload, Some(&mut timer))?;
    if let Some(page) = &mut facts {
        project(page);
    }
    Ok(facts)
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
    let packed = PackedFacts::decode(&decoded)?;
    if let Some(timer) = &mut timer {
        timer.lap("revision.cache.decode", packed.relation_count());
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
        timer.lap("revision.cache.pack", packed.relation_count());
    }
    let bytes = packed.encode()?;
    if let Some(timer) = &mut timer {
        timer.record(
            "revision.cache.encode",
            "packed",
            facts.relations.len(),
            bytes.len(),
        );
    }
    let payload = zstd::bulk::compress(&bytes, 1)?;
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
        pages::encode(facts, None)?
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
    use std::io::{BufWriter, Write};
    // The reader bounds expansion from the zstd frame header. Measure JSON
    // without retaining it, then pledge the same length for streaming output.
    let mut size = JsonSize(0);
    serde_json::to_writer(&mut size, side)?;
    let mut encoder = zstd::Encoder::new(BoundedJson::<MAX_STORED_BYTES>(Vec::new()), 1)?;
    encoder.set_pledged_src_size(Some(size.0 as u64))?;
    {
        let mut writer = BufWriter::with_capacity(64 * 1024, &mut encoder);
        serde_json::to_writer(&mut writer, side)?;
        writer.flush()?;
    }
    let bytes = encoder.finish()?.0;
    store_entry(db, key, &bytes, &[])
}

struct JsonSize(usize);

impl std::io::Write for JsonSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_EXPANDED_BYTES - self.0 {
            return Err(std::io::Error::other("diff exceeds cache limit"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
        let decoded = read(&db, &key, |_| {})?.expect("packed cache hit");
        assert_eq!(
            serde_json::to_value(&original)?,
            serde_json::to_value(&decoded)?
        );
        for (before, after) in original.relations.iter().zip(&decoded.relations) {
            assert_eq!(before.confidence.to_bits(), after.confidence.to_bits());
        }
        db.execute("UPDATE code_revision_graph SET checksum=randomblob(32)", [])?;
        assert!(read(&db, &key, |_| {})?.is_none());
        Ok(())
    }

    #[test]
    fn stream_keeps_internal_rows_even_if_a_page_exceeds_the_limit() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let key = [43; 32];
        for oversized in [false, true] {
            let mut original = facts();
            let mut edge = original.relations[0].clone();
            edge.to_id = "lib.rs#甲".into();
            let mut rows = vec![original.relations.remove(0); 17000];
            rows[0] = edge.clone();
            rows[16999] = edge;
            // Escaped JSON metadata exceeds 16 MiB in the first page.
            if oversized {
                rows[1].call_name = "\0".repeat(3 * 1024 * 1024);
            }
            original.relations.clear();
            let sites = crate::revision::ResolvedSites {
                count: rows.len(),
                rows: Box::new(rows.into_iter()),
            };
            let retained = store_projected(&db, Some(&key), &original, sites, studio_edge);
            assert_eq!(retained.len(), 2);
            let stored = read(&db, &key, |_| {})?.unwrap();
            assert_eq!(stored.relations.len(), 17000);
            assert!(stored.relations[1].call_name.len() < 100);
        }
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
        original.relations[16383].to_id = "unresolved:x".into();
        original.relations[16384].to_id = "lib.rs#甲".into();
        original.relations[16384].kind = "USES_TYPE".into();
        let (header, parts) = pages::encode(&original, None)?;
        assert!(parts.len() >= 5);
        store_entry(&db, &key, &header, &parts)?;
        let studio = read(&db, &key, |page| project_page(page, studio_edge))?.unwrap();
        assert_eq!(studio.relations.len(), 1);
        assert_eq!(studio.relations[0].kind, "USES_TYPE");
        assert!(studio.unresolved_calls.is_empty() && studio.externals.is_empty());
        let loaded = read(&db, &key, |_| {})?.unwrap();
        assert_eq!(serde_json::to_vec(&original)?, serde_json::to_vec(&loaded)?);
        assert_eq!(
            loaded.relations[16384].confidence.to_bits(),
            original.relations[16384].confidence.to_bits()
        );
        db.execute_batch("CREATE TRIGGER fail_page BEFORE INSERT ON code_revision_graph_page WHEN NEW.part=2 BEGIN SELECT RAISE(ABORT,'test'); END;")?;
        assert!(store_entry(&db, &key, &header, &parts).is_err());
        assert!(read(&db, &key, |_| {})?.is_some());
        db.execute_batch("DROP TRIGGER fail_page; UPDATE code_revision_graph_page SET payload=zeroblob(12) WHERE part=2;")?;
        assert!(read(&db, &key, |page| project_page(page, studio_edge)).is_err());
        assert!(read(&db, &key, |_| {}).is_err());
        store_entry(&db, &key, &header, &parts)?;
        db.execute("DELETE FROM code_revision_graph_page WHERE part=3", [])?;
        assert!(read(&db, &key, |_| {}).is_err());
        for i in 0..MAX_ENTRIES {
            store(&db, &[i as u8; 32], &facts())?;
        }
        assert!(read(&db, &key, |_| {})?.is_none());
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
        bad_string.relations.to_mut()[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(bad_string.unpack().is_err());
        let mut bad_provenance = PackedFacts::pack(&original)?;
        bad_provenance.relations.to_mut()[40] = 255;
        assert!(bad_provenance.unpack().is_err());
        // Old cache payloads are JSON rather than a versioned binary envelope.
        let legacy = serde_json::to_vec(&original)?;
        assert!(PackedFacts::decode(&legacy).is_err());
        let valid = PackedFacts::pack(&original)?.encode()?;
        assert!(PackedFacts::decode(&valid[..valid.len() - 1]).is_err());
        let mut bad_count = valid;
        bad_count[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(PackedFacts::decode(&bad_count).is_err());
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
