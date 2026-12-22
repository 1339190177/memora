//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref without modifying working-tree index facts.
use crate::{
    git::{self, GitRepo},
    graph,
    identity::{self, assign_ids},
    parse::{self, ExtractMode},
    profile::IndexProfile,
    provenance::{self, Provenance},
    relations,
    resolve::PathDeps,
    revcache::{self, CachedParse},
    revision_paths::{PathSelectionSummary, RevisionPaths},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

mod batched;
pub(crate) use batched::ResolvedSites;
mod groups;
pub(crate) mod projection;
mod raw_audit;
mod resolved;
pub use groups::{FilePair, RelationGroups, SymbolPair};

const PARSE_CACHE_LIMIT: usize = 2048;
// A count limit alone allows a few large files to retain hundreds of MiB
// of parser products after their revision has been exported. Bound the
// approximate heap footprint independently of the number of cached files.
const PARSE_CACHE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) type ParsedUnit = parse::Extracted;

struct CachedUnit {
    unit: Arc<ParsedUnit>,
    bytes: usize,
}

#[derive(Default)]
struct ParseCache {
    entries: HashMap<(String, String), CachedUnit>,
    order: VecDeque<(String, String)>,
    bytes: usize,
}

impl From<CachedParse> for ParsedUnit {
    fn from(value: CachedParse) -> Self {
        Self {
            symbols: value.symbols,
            imports: value.imports,
            impls: value.impls,
            package: value.package,
        }
    }
}

impl From<crate::tree::ParsedFile> for ParsedUnit {
    fn from(value: crate::tree::ParsedFile) -> Self {
        let mut symbols = value.symbols;
        // Graph and Index extraction build the same deep symbols, imports and
        // relations. Index alone captures searchable chunks and Rust operation
        // evidence. Keep only the fields produced by Graph extraction.
        for symbol in &mut symbols {
            symbol.chunks = Vec::new();
            symbol.behavior = String::new();
            symbol.facts = Vec::new();
            symbol.flow = Default::default();
        }
        Self {
            symbols,
            imports: value.imports,
            impls: value.impls,
            package: value.package,
        }
    }
}

fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ParseCache::default()))
}

fn cache_grammar(path: &str) -> String {
    if let Some(kind) = crate::resources::cache_kind(Path::new(path)) {
        return kind.into();
    }
    if crate::lang::Family::shell(Path::new(path)).is_some() {
        return crate::identity::language(path).into();
    }
    match Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("tsx") => "tsx".into(),
        Some("ts" | "mts" | "cts") => "ts".into(),
        Some("sql" | "ddl" | "dml") => "sql".into(),
        Some("cob" | "cbl" | "cpy" | "cobol") => "cobol".into(),
        Some("graphql" | "gql") => "graphql".into(),
        Some(ext) => ext.into(),
        None => "unknown".into(),
    }
}

/// A conservative estimate of parser heap storage. Each nonempty BTreeSet
/// has node storage even for a single site; count that capacity as well as
/// the site strings. The transient graph's Arc references are independent of
/// this process-wide retention budget.
fn estimated_unit_bytes(unit: &ParsedUnit) -> usize {
    use std::mem::size_of;
    fn vec_bytes<T>(values: &Vec<T>) -> usize {
        values.capacity() * size_of::<T>()
    }
    let mut bytes = unit.symbols.capacity() * size_of::<parse::Symbol>()
        + unit.imports.capacity() * size_of::<crate::imports::Import>()
        + unit.impls.capacity() * size_of::<parse::TraitImpl>()
        + unit.package.as_ref().map_or(0, String::capacity);
    for binding in &unit.imports {
        bytes += binding.local.capacity() + binding.module.capacity() + binding.original.capacity();
    }
    for implementation in &unit.impls {
        bytes += implementation.trait_name.capacity() + implementation.type_name.capacity();
    }
    for symbol in &unit.symbols {
        bytes += symbol.name.capacity()
            + symbol.qualified.capacity()
            + symbol.kind.capacity()
            + symbol.signature.capacity()
            + symbol.body_hash.capacity()
            + symbol.behavior.capacity();
        for sites in std::iter::once(&symbol.calls).chain(
            parse::relation_sites(symbol)
                .into_iter()
                .map(|(_, sites)| sites),
        ) {
            // Conservative occupancy allowance for sparse tree nodes.
            bytes += sites.len().div_ceil(6) * (12 * size_of::<graph::Site>() + 64);
            for site in sites {
                bytes += site.name.capacity()
                    + site.receiver.capacity()
                    + site.inference.as_ref().map_or(0, String::capacity)
                    + site.inferred_type.as_ref().map_or(0, String::capacity);
            }
        }
        bytes += symbol.http.requests.capacity() * size_of::<(String, usize, String)>()
            + symbol.http.endpoints.capacity() * size_of::<(String, String)>()
            + vec_bytes(&symbol.http.branches);
        for (route, _, payload) in &symbol.http.requests {
            bytes += route.capacity() + payload.capacity();
        }
        for (route, tag) in &symbol.http.endpoints {
            bytes += route.capacity() + tag.capacity();
        }
        for branch in &symbol.http.branches {
            bytes += branch.route.capacity() + branch.tag.capacity() + branch.operation.capacity();
        }
    }
    bytes
}

impl ParseCache {
    fn insert(
        &mut self,
        key: (String, String),
        unit: Arc<ParsedUnit>,
        bytes: usize,
        budget: usize,
    ) {
        if bytes > budget {
            return;
        }
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        if let Some(old) = self.entries.insert(key, CachedUnit { unit, bytes }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        while self.bytes > budget || self.entries.len() > PARSE_CACHE_LIMIT {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes -= old.bytes;
            }
        }
    }
}

fn remember(cache: &mut ParseCache, key: (String, String), unit: Arc<ParsedUnit>) {
    let bytes = estimated_unit_bytes(&unit) + 2 * (key.0.capacity() + key.1.capacity()) + 128;
    cache.insert(key, unit, bytes, PARSE_CACHE_BYTES);
}

fn parse_one(path: &str, src: &str, mode: ExtractMode) -> Result<ParsedUnit> {
    parse::extract_path_with(Path::new(path), src, mode)
}

fn cache_key(path: &str, src: &str, mode: ExtractMode) -> (String, String) {
    let grammar = cache_grammar(path);
    // Some resource names incorporate their repository-relative path.
    let grammar = if crate::resources::supports(Path::new(path)) {
        format!("{grammar}:{path}")
    } else {
        grammar
    };
    let grammar = match mode {
        ExtractMode::Syntax => format!("syntax:{grammar}"),
        ExtractMode::Fast => format!("fast:{grammar}"),
        _ => grammar,
    };
    (grammar, revcache::digest(src))
}

/// Controls which facts are built and reused in a committed export.
#[derive(Clone, Copy)]
pub(crate) enum RevisionDepth {
    Syntax,
    Fast,
    Resolved,
}

impl RevisionDepth {
    pub(crate) fn for_profile(profile: IndexProfile) -> Self {
        match profile {
            IndexProfile::SyntaxOnly => Self::Syntax,
            IndexProfile::Fast => Self::Fast,
            IndexProfile::Full => Self::Resolved,
        }
    }

    pub(crate) fn cache_tag(self) -> &'static [u8] {
        match self {
            Self::Syntax => b"syntax",
            Self::Fast => b"fast",
            Self::Resolved => b"resolved",
        }
    }

    pub(crate) fn extract_mode(self) -> ExtractMode {
        match self {
            Self::Syntax => ExtractMode::Syntax,
            Self::Fast => ExtractMode::Fast,
            Self::Resolved => ExtractMode::Graph,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RevSymbol {
    pub id: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub body_hash: String,
    pub is_test: bool,
    pub language: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RevRelation {
    pub from_id: String,
    pub to_id: String,
    pub kind: String,
    pub line: usize,
    pub resolution: String,
    pub confidence: f64,
    pub provenance: Provenance,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_receiver: String,
}

/// A parser call site without a graph target. Reuse the linker's interned
/// strings instead of keeping a second raw relation graph in memory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UnresolvedCall {
    pub from_id: Arc<str>,
    pub line: usize,
    pub name: Arc<str>,
    pub receiver: Arc<str>,
    pub resolution: Arc<str>,
}

impl UnresolvedCall {
    pub(crate) fn relation(&self) -> RevRelation {
        RevRelation {
            from_id: self.from_id.to_string(),
            to_id: format!("unresolved:{}:{}", self.receiver, self.name),
            kind: "CALLS".into(),
            line: self.line,
            resolution: self.resolution.to_string(),
            confidence: 0.0,
            provenance: Provenance::Ambiguous,
            call_name: self.name.to_string(),
            call_receiver: self.receiver.to_string(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RevisionGraph {
    pub rev: String,
    pub(crate) tree: String,
    pub(crate) path_selection: PathSelectionSummary,
    pub(crate) unreadable_sources: Vec<String>,
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    /// Parser call sites without a resolved target, retained for caller coverage.
    pub(crate) unresolved_calls: Vec<UnresolvedCall>,
    pub externals: BTreeSet<String>,
    pub manifests: Vec<(PathBuf, String)>,
    pub(crate) parsed: BTreeMap<String, Arc<ParsedUnit>>,
    pub(crate) groups: Vec<RelationGroups>,
    pub(crate) cache_segments: Vec<crate::revision_cache::CacheSegment>,
    pub(crate) cache_logical_bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Complete,
    DiffCalls,
}

impl RevisionGraph {
    /// Cached per-source contributions in revision relation order. Numeric
    /// endpoints and site offsets are valid for this immutable graph snapshot.
    pub fn relation_groups(&self) -> Option<&[RelationGroups]> {
        (!self.groups.is_empty()).then_some(&self.groups)
    }

    pub fn take_relation_groups(&mut self) -> Vec<RelationGroups> {
        std::mem::take(&mut self.groups)
    }

    #[cfg(test)]
    pub(crate) fn load_selected(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<Self> {
        Self::load_selected_inner(repo, rev, db, selected, depth, true).map(|(graph, _)| graph)
    }

    // Committed exports and navigation retain the final graph facts only.
    // Parser products are needed to prove/link the revision, not to serve it.
    #[cfg(test)]
    pub(crate) fn load_selected_for_cache(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<Self> {
        let (mut graph, sites) = Self::prepare_selected(repo, rev, db, selected, depth)?;
        if let Some(sites) = sites {
            sites.materialize(&mut graph);
        }
        Ok(graph)
    }

    pub(crate) fn prepare_selected(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<(Self, Option<ResolvedSites>)> {
        Self::load_selected_inner(repo, rev, db, selected, depth, false)
    }

    fn load_selected_inner(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
        retain_parsed: bool,
    ) -> Result<(Self, Option<ResolvedSites>)> {
        let mut graph = Self {
            rev: rev.to_owned(),
            path_selection: selected.summary,
            ..Self::default()
        };
        let mut timer = crate::IndexTimer::start();
        let blobs = repo.tree_blobs(rev, &selected.source)?;
        timer.lap("revision.source_read", blobs.len());
        graph.unreadable_sources = selected
            .source
            .iter()
            .filter(|path| !blobs.contains_key(*path))
            .cloned()
            .collect();
        if !matches!(depth, RevisionDepth::Syntax) {
            graph.manifests = repo
                .tree_blobs(rev, &selected.manifests)?
                .into_iter()
                .map(|(path, text)| (PathBuf::from(path), text))
                .collect();
            timer.lap("revision.manifest_read", graph.manifests.len());
        }
        if !retain_parsed
            && matches!(depth, RevisionDepth::Resolved)
            && graph.unreadable_sources.is_empty()
            && graph.manifests.len() == selected.manifests.len()
            && let Some(db) = db
            && let Ok(Some(mut projected)) = Self::try_project(db, repo, &blobs, &graph.manifests)
        {
            projected.rev = graph.rev;
            projected.path_selection = graph.path_selection;
            projected.manifests = graph.manifests;
            return Ok((projected, None));
        }
        if !retain_parsed
            && matches!(depth, RevisionDepth::Resolved)
            && batched::eligible(&blobs, db, repo)
        {
            let sites = graph.build_batched(blobs, db, repo, Projection::Complete)?;
            return Ok((graph, Some(sites)));
        }
        // Use the existing deferred raw relation path on a projection miss.
        let defer_relations = matches!(depth, RevisionDepth::Resolved);
        graph.add_blobs_with_projection(blobs, db, repo, depth.extract_mode(), !defer_relations)?;
        timer.lap("revision.raw_graph", graph.symbols.len());
        match depth {
            RevisionDepth::Resolved => {
                let links = match db
                    .and_then(|db| graph.try_reuse_links_inner(db, repo, selected, !retain_parsed))
                {
                    Some(links) => links,
                    None => graph.resolve_links_certified(db, repo, selected)?,
                };
                let ranges = graph.project_resolved_links(
                    links,
                    retain_parsed,
                    db.is_some() && !retain_parsed,
                );
                if let Some(db) = db
                    && !ranges.is_empty()
                    && graph.unreadable_sources.is_empty()
                {
                    let _ = resolved::seed(db, repo, &mut graph, ranges);
                }
            }
            RevisionDepth::Fast => crate::fast::link(&mut graph),
            RevisionDepth::Syntax => {}
        }
        if !retain_parsed {
            graph.parsed.clear();
        }
        Ok((graph, None))
    }

    pub(super) fn try_project(
        db: &Connection,
        repo: &GitRepo,
        blobs: &BTreeMap<String, String>,
        manifests: &[(PathBuf, String)],
    ) -> Result<Option<Self>> {
        let mut timer = crate::IndexTimer::start();
        let Some(project) = repo.root().to_str() else {
            return Ok(None);
        };
        let cache_active = resolved::ensure_table(db).is_ok();
        // Proof, raw projections and resolved links share one SQLite snapshot.
        let tx = db.unchecked_transaction()?;
        let files = blobs
            .iter()
            .map(|(path, source)| (path.clone(), revcache::digest(source)))
            .collect::<BTreeMap<_, _>>();
        let Some(sources) =
            crate::revision_reuse::projection_sources(&tx, repo, &files, manifests)?
        else {
            return Ok(None);
        };
        timer.lap("revision.projection.proof", sources.len());
        let (symbols, inventory) = crate::revision_reuse::read_projection_symbols(&tx, project)?;
        timer.lap("revision.projection.symbols", symbols.len());
        // Decode one bounded source batch, apply its resolved evidence and
        // drop the raw facts before reading the next batch. The same emitter
        // and compact unresolved-call evidence preserve the main path's order.
        let Some(graph) =
            projection::load(&tx, project, &sources, symbols, &inventory, cache_active)?
        else {
            return Ok(None);
        };
        if graph.files != files {
            return Ok(None);
        }
        tx.commit()?;
        timer.lap(
            "revision.projection.project_resolved",
            graph.relations.len(),
        );
        timer.record("revision.projection.hit", "certified", graph.files.len(), 0);
        Ok(Some(graph))
    }

    pub(crate) fn symbols_selected(
        repo: &GitRepo,
        rev: &str,
        db: &Connection,
        paths: &[String],
        depth: RevisionDepth,
    ) -> Result<Vec<RevSymbol>> {
        let blobs = repo.tree_blobs(rev, paths)?;
        let repository = git::repository_key(repo.root()).ok();
        let parse = |db| parse_many(&blobs, db, repository.as_ref(), depth.extract_mode());
        let units = parse(Some(db)).or_else(|_| parse(None))?;
        let mut symbols = Vec::new();
        for (path, unit) in units {
            let ids = assign_ids(&path, &unit.symbols);
            symbols.extend(
                unit.symbols
                    .iter()
                    .zip(ids)
                    .map(|(symbol, id)| revision_symbol(&path, symbol, id)),
            );
        }
        Ok(symbols)
    }

    pub(crate) fn working_light(
        tree: &crate::tree::TrackedTree,
        mode: ExtractMode,
    ) -> Result<Self> {
        let mut graph = Self::default();
        let mut blobs = BTreeMap::new();
        for path in tree.snapshot_paths() {
            let source = parse::supports(Path::new(path));
            match crate::read(&tree.root, path) {
                Ok(Some(src)) if source => {
                    blobs.insert(path.to_owned(), src);
                }
                Ok(Some(src)) => {
                    graph.files.insert(path.into(), crate::digest(&src));
                    if mode == ExtractMode::Fast && git::is_resolution_manifest(Path::new(path)) {
                        graph.manifests.push((path.into(), src));
                    }
                }
                Ok(None) | Err(_) if source => graph.unreadable_sources.push(path.to_owned()),
                Ok(None) | Err(_) => {}
            }
        }
        let units = parse_many(&blobs, None, None, mode)?;
        for (path, src) in blobs {
            if let Some(unit) = units.get(&path) {
                graph.add_parsed_digest(&path, &crate::digest(&src), unit)?;
            }
        }
        if mode == ExtractMode::Fast {
            crate::fast::link(&mut graph);
        }
        Ok(graph)
    }

    pub fn load(repo: &GitRepo, rev: &str) -> Result<Self> {
        Self::load_cached(repo, rev, None)
    }

    /// Diff needs the full linker inventory, but only CALLS contribute to
    /// dependent counts. This partial projection must never enter graph caches.
    pub(crate) fn for_diff(repo: &GitRepo, rev: &str, db: Option<&Connection>) -> Result<Self> {
        let paths = repo.source_files(rev)?;
        let blobs = repo.tree_blobs(rev, &paths)?;
        let mut graph = Self {
            rev: rev.to_owned(),
            manifests: repo.manifests(rev)?,
            ..Self::default()
        };
        if batched::eligible(&blobs, None, repo) {
            graph
                .build_batched(blobs, db, repo, Projection::DiffCalls)?
                .materialize(&mut graph);
        } else {
            graph.add_blobs(blobs, db, repo, ExtractMode::Graph)?;
            graph.resolve_links()?;
        }
        Ok(graph)
    }

    pub fn load_cached(repo: &GitRepo, rev: &str, db: Option<&Connection>) -> Result<Self> {
        let mut graph = Self::load_unresolved_cached(repo, rev, db, None)?;
        graph.resolve_links()?;
        Ok(graph)
    }

    pub fn load_unresolved(repo: &GitRepo, rev: &str) -> Result<Self> {
        Self::load_unresolved_cached(repo, rev, None, None)
    }

    pub fn load_unresolved_cached(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        paths: Option<&[String]>,
    ) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths_from_tree = paths.is_none();
        let paths = match paths {
            Some(paths) => paths
                .iter()
                .filter(|path| !git::skip_revision_path(path))
                .filter(|path| parse::supports(Path::new(path)))
                .cloned()
                .collect::<Vec<_>>(),
            None => repo.source_files(&rev)?,
        };
        let blobs = if paths_from_tree {
            repo.tree_blobs(&rev, &paths)?
        } else {
            repo.blobs(&rev, &paths)?
        };
        graph.add_blobs(blobs, db, repo, ExtractMode::Graph)?;
        Ok(graph)
    }

    /// Rebuild `head` by reusing parse products for paths whose blobs did not
    /// change. Only added or modified files are read from Git again.
    pub fn load_reusing(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        previous: &Self,
        changed: &BTreeSet<String>,
    ) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths = repo.source_files(&rev)?;
        let mut reuse = Vec::new();
        let mut reload = Vec::new();
        for path in paths {
            if !changed.contains(&path)
                && previous.parsed.contains_key(&path)
                && previous.files.contains_key(&path)
            {
                reuse.push(path);
            } else {
                reload.push(path);
            }
        }
        for path in reuse {
            if let Some(unit) = previous.parsed.get(&path) {
                let digest = previous.files.get(&path).cloned().unwrap_or_default();
                graph.add_parsed_digest(&path, &digest, unit)?;
            }
        }
        if !reload.is_empty() {
            graph.add_blobs(
                repo.tree_blobs(&rev, &reload)?,
                db,
                repo,
                ExtractMode::Graph,
            )?;
        }
        Ok(graph)
    }

    pub fn from_sources(rev: &str, files: &[(&str, &str)]) -> Result<Self> {
        let mut graph = Self {
            rev: rev.into(),
            ..Self::default()
        };
        let mut blobs = BTreeMap::new();
        for (path, src) in files {
            blobs.insert((*path).to_owned(), (*src).to_owned());
        }
        let parsed = parse_many(&blobs, None, None, ExtractMode::Graph)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                graph.add_parsed(&path, &src, unit)?;
            }
        }
        graph.resolve_links()?;
        Ok(graph)
    }

    fn add_parsed(&mut self, path: &str, src: &str, unit: &Arc<ParsedUnit>) -> Result<()> {
        self.add_parsed_digest(path, &revcache::digest(src), unit)
    }

    fn add_blobs(
        &mut self,
        blobs: BTreeMap<String, String>,
        db: Option<&Connection>,
        repo: &GitRepo,
        mode: ExtractMode,
    ) -> Result<()> {
        self.add_blobs_with_projection(blobs, db, repo, mode, true)
    }

    fn add_blobs_with_projection(
        &mut self,
        blobs: BTreeMap<String, String>,
        db: Option<&Connection>,
        repo: &GitRepo,
        mode: ExtractMode,
        project_raw_relations: bool,
    ) -> Result<()> {
        let repository = if mode == ExtractMode::Graph && db.is_some() {
            git::repository_key(repo.root()).ok()
        } else {
            None
        };
        let parsed = parse_many(&blobs, db, repository.as_ref(), mode)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                self.record_parsed(&path, &revcache::digest(&src), unit);
                if project_raw_relations {
                    Self::raw_relations(
                        &path,
                        &unit.symbols,
                        &unit.imports,
                        &mut self.externals,
                        |relation| self.relations.push(relation),
                    );
                }
            }
        }
        Ok(())
    }

    fn add_parsed_digest(
        &mut self,
        path: &str,
        digest: &str,
        unit: &Arc<ParsedUnit>,
    ) -> Result<()> {
        self.record_parsed(path, digest, unit);
        Self::raw_relations(
            path,
            &unit.symbols,
            &unit.imports,
            &mut self.externals,
            |relation| self.relations.push(relation),
        );
        Ok(())
    }

    fn record_parsed(&mut self, path: &str, digest: &str, unit: &Arc<ParsedUnit>) {
        self.parsed.insert(path.to_owned(), unit.clone());
        self.record_symbols(path, digest, unit);
    }

    fn record_symbols(&mut self, path: &str, digest: &str, unit: &ParsedUnit) {
        self.files.insert(path.to_owned(), digest.to_owned());
        self.record_source_symbols(path, &unit.symbols);
    }

    fn record_source_symbols(&mut self, path: &str, symbols: &[parse::Symbol]) {
        let ids = assign_ids(path, symbols);
        for (symbol, id) in symbols.iter().zip(ids) {
            self.symbols.push(revision_symbol(path, symbol, id));
        }
    }

    fn raw_calls(id: &str, symbol: &parse::Symbol, mut emit: impl FnMut(RevRelation)) {
        for call in &symbol.calls {
            emit(RevRelation {
                from_id: id.to_owned(),
                to_id: format!("unresolved:{}:{}", call.receiver, call.name),
                kind: "CALLS".into(),
                line: call.line,
                resolution: call
                    .inference
                    .clone()
                    .unwrap_or_else(|| "unresolved".into()),
                confidence: 0.0,
                provenance: Provenance::Ambiguous,
                call_name: call.name.clone(),
                call_receiver: call.receiver.clone(),
            });
        }
    }

    fn raw_relations(
        path: &str,
        symbols: &[parse::Symbol],
        imports: &[crate::imports::Import],
        externals: &mut BTreeSet<String>,
        mut emit: impl FnMut(RevRelation),
    ) {
        for import in imports {
            externals.insert(import.module.clone());
            emit(RevRelation {
                from_id: format!("file:{path}"),
                to_id: format!("external:import:{}", import.module),
                kind: "IMPORTS".into(),
                line: import.line,
                resolution: "import".into(),
                confidence: 1.0,
                provenance: Provenance::Extracted,
                call_name: String::new(),
                call_receiver: String::new(),
            });
        }
        let ids = assign_ids(path, symbols);
        for (symbol, id) in symbols.iter().zip(ids) {
            Self::raw_calls(&id, symbol, &mut emit);
            for (kind, sites) in parse::relation_sites(symbol) {
                for site in sites {
                    let (to_id, resolution, confidence, provenance) = if let Some((to_id, _, _)) =
                        relations::external_descriptor(kind, &site.name)
                    {
                        (to_id, "pattern".into(), 0.7, Provenance::Inferred)
                    } else {
                        (
                            format!("unresolved:{}", site.name),
                            site.inference
                                .as_deref()
                                .filter(|inference| *inference == graph::CONSTRUCTOR_CANDIDATE)
                                .unwrap_or("unresolved")
                                .into(),
                            0.0,
                            Provenance::Ambiguous,
                        )
                    };
                    emit(RevRelation {
                        from_id: id.clone(),
                        to_id,
                        kind: kind.into(),
                        line: site.line,
                        resolution,
                        confidence,
                        provenance,
                        call_name: site.name.clone(),
                        call_receiver: site.receiver.clone(),
                    });
                    if let Some((_, external_kind, value)) =
                        relations::external_descriptor(kind, &site.name)
                    {
                        externals.insert(format!("{external_kind}:{value}"));
                    }
                }
            }
            if let [(route, _)] = symbol.http.endpoints.as_slice() {
                emit(RevRelation {
                    from_id: id.clone(),
                    to_id: format!("external:route:{route}"),
                    kind: "HANDLES_ROUTE".into(),
                    line: symbol.start,
                    resolution: "pattern".into(),
                    confidence: 0.7,
                    provenance: provenance::http_route(),
                    call_name: String::new(),
                    call_receiver: String::new(),
                });
                externals.insert(format!("route:{route}"));
            }
        }
    }

    fn project_resolved_links(
        &mut self,
        mut links: ResolvedLinks,
        retain_parsed: bool,
        collect_ranges: bool,
    ) -> Vec<resolved::SourceRange> {
        let mut timer = crate::IndexTimer::start();
        // Reserve the raw upper bound once; growing a million-row Vec can
        // otherwise briefly keep both the old and new allocations alive.
        let raw_count = self
            .parsed
            .values()
            .map(|unit| {
                unit.imports.len()
                    + unit
                        .symbols
                        .iter()
                        .map(|symbol| {
                            symbol.calls.len()
                                + parse::relation_sites(symbol)
                                    .iter()
                                    .map(|(_, sites)| sites.len())
                                    .sum::<usize>()
                                + usize::from(symbol.http.endpoints.len() == 1)
                        })
                        .sum::<usize>()
            })
            .sum::<usize>();
        self.relations
            .reserve(raw_count + links.similar.len() + links.returns.len() + links.overrides.len());
        // Keep canonical file/site order. Emit only surviving resolved edges,
        // releasing the parser products file by file when the caller does not
        // need them for historical diff reuse or auditing.
        let mut ranges = Vec::new();
        let mut symbol_start = 0;
        for (path, unit) in std::mem::take(&mut self.parsed) {
            let relation_start = self.relations.len();
            let call_start = self.unresolved_calls.len();
            let mut externals = BTreeSet::new();
            Self::raw_relations(
                &path,
                &unit.symbols,
                &unit.imports,
                &mut externals,
                |mut relation| {
                    links.apply_relation(&mut relation);
                    if keep_relation(&relation) {
                        self.relations.push(relation);
                    } else if relation.kind == "CALLS" {
                        self.unresolved_calls.push(links.unresolved_call(&relation));
                    }
                },
            );
            let symbol_end = symbol_start + unit.symbols.len();
            if collect_ranges {
                ranges.push(resolved::SourceRange {
                    path: path.clone(),
                    symbols: symbol_start..symbol_end,
                    relations: relation_start..self.relations.len(),
                    calls: call_start..self.unresolved_calls.len(),
                    externals: externals.clone(),
                });
            }
            self.externals.append(&mut externals);
            symbol_start = symbol_end;
            if retain_parsed {
                self.parsed.insert(path, unit);
            }
        }
        links.append_derived(self);
        drop(links);
        timer.lap("revision.links.project_resolved", self.relations.len());
        ranges
    }

    /// Resolve CALLS with the same import / receiver / path linker used by the
    /// working-tree index.
    pub fn resolve_links(&mut self) -> Result<()> {
        let mut db = self.scratch_connection()?;
        let tx = db.transaction()?;
        let links = self.resolve_links_in(&tx)?;
        tx.commit()?;
        drop(db);
        self.apply_links(links);
        Ok(())
    }

    fn resolve_links_certified(
        &self,
        db: Option<&Connection>,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Result<ResolvedLinks> {
        if let Some(db) = db
            && let Some(links) = self.try_certify_existing(db, repo, selected)
        {
            return Ok(links);
        }
        // Legacy databases and invalidated certificates have no evidence that
        // every working-index relation matches the immutable graph. The
        // reference build supplies that evidence once without rebuilding or
        // modifying the working index's symbol/link/search rows.
        let mut scratch = self.scratch_connection()?;
        let tx = scratch.transaction()?;
        let links = self.resolve_links_in(&tx)?;
        if let Some(db) = db {
            self.try_certify_links(db, repo, selected, &tx, &links);
        }
        tx.commit()?;
        Ok(links)
    }

    fn scratch_connection(&self) -> Result<Connection> {
        // A full repository can produce millions of call/relation rows.
        // A private temporary SQLite database spills clean pages to disk;
        // small graphs retain the cheap in-memory path.
        let large = self.symbols.len() >= 20_000
            || self.relations.len() >= 200_000
            || self
                .parsed
                .values()
                .flat_map(|unit| &unit.symbols)
                .map(|symbol| symbol.calls.len())
                .sum::<usize>()
                >= 100_000;
        Self::open_scratch(large)
    }

    fn open_scratch(large: bool) -> Result<Connection> {
        let db = if large {
            let db = Connection::open("")?;
            db.execute_batch("PRAGMA cache_size=-32768; PRAGMA temp_store=FILE; PRAGMA cache_spill=ON; PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
            db
        } else {
            Connection::open_in_memory()?
        };
        memora_storage::apply_sql(&db, &transient_schema())?;
        Ok(db)
    }

    fn try_certify_existing(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Option<ResolvedLinks> {
        let mut timer = crate::IndexTimer::start();
        let result = (|| -> Result<Option<ResolvedLinks>> {
            let Some(project) = repo.root().to_str() else {
                return Ok(None);
            };
            let tx = db.unchecked_transaction()?;
            let Some(proof) = crate::revision_reuse::revision_proof(&tx, repo, self, selected)?
            else {
                return Ok(None);
            };
            if !raw_audit::matches(&tx, project, self)? {
                return Ok(None);
            }
            timer.lap("revision.links.certify_raw_audit", self.symbols.len());
            let before = raw_audit::hierarchy_digest(&tx, project)?;
            let mut paths = PathDeps::default();
            for (manifest, src) in &self.manifests {
                paths.collect(manifest, src);
            }
            tx.execute_batch("SAVEPOINT certify_existing_links")?;
            raw_audit::watch_changes(&tx)?;
            let candidates = graph::link(&tx, project, &paths)?;
            let changed = raw_audit::has_changes(&tx)?;
            let after = raw_audit::hierarchy_digest(&tx, project)?;
            tx.execute_batch("ROLLBACK TO certify_existing_links; RELEASE certify_existing_links")?;
            timer.lap(
                "revision.links.certify_existing_verify",
                self.relations.len(),
            );
            if changed || before != after {
                return Ok(None);
            }
            let links = ResolvedLinks::read(&tx, project, &self.symbols)?;
            crate::revision_reuse::certify_revision(&tx, &proof, true, Some(candidates))?;
            tx.commit()?;
            proof.cache_projection(db, self);
            timer.lap(
                "revision.links.certify_existing_write",
                links.relations.len() + links.calls.len(),
            );
            Ok(Some(links))
        })();
        result.ok().flatten()
    }

    fn try_certify_links(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
        scratch: &Connection,
        expected: &ResolvedLinks,
    ) {
        let mut clock = crate::IndexTimer::start();
        let result = (|| -> Result<bool> {
            let Some(project) = repo.root().to_str() else {
                return Ok(false);
            };
            // A read snapshot must protect the inventory, link comparison
            // and certificate write together. If a concurrent index refresh
            // prevents the upgrade, return the independent revision graph.
            let tx = db.unchecked_transaction()?;
            let Some(proof) = crate::revision_reuse::revision_proof(&tx, repo, self, selected)?
            else {
                return Ok(false);
            };
            clock.lap("revision.links.certify_proof", self.files.len());
            let actual = ResolvedLinks::read(&tx, project, &self.symbols)?;
            if !expected.exact_eq(&actual) {
                return Ok(false);
            }
            clock.lap(
                "revision.links.certify_compare",
                actual.relations.len() + actual.calls.len(),
            );
            // Matching exported links certify this input. Only a complete
            // raw audit is sufficient to carry that trust through a later
            // localized index refresh.
            let trusted = same_link_inputs(scratch, &tx, project).unwrap_or(false);
            clock.record(
                "revision.links.certify_inputs",
                if trusted { "trusted" } else { "output_only" },
                self.symbols.len(),
                0,
            );
            crate::revision_reuse::certify_revision(&tx, &proof, trusted, None)?;
            tx.commit()?;
            if trusted {
                proof.cache_projection(db, self);
            }
            clock.lap("revision.links.certify_write", 1);
            Ok(true)
        })();
        if !matches!(result, Ok(true)) {
            clock.lap("revision.links.certify_miss", 0);
        }
    }

    #[cfg(test)]
    fn try_reuse_links(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
    ) -> Option<ResolvedLinks> {
        self.try_reuse_links_inner(db, repo, selected, false)
    }

    fn try_reuse_links_inner(
        &self,
        db: &Connection,
        repo: &GitRepo,
        selected: &RevisionPaths,
        repair_projection: bool,
    ) -> Option<ResolvedLinks> {
        let mut clock = crate::IndexTimer::start();
        // The proof and the relation reads must see the same SQLite snapshot.
        // Collect the projection before changing the raw revision graph, so a
        // missing certificate or failed read can fall back to the full linker.
        let reused = (|| -> Result<Option<ResolvedLinks>> {
            let Some(project) = repo.root().to_str() else {
                return Ok(None);
            };
            let tx = db.unchecked_transaction()?;
            if !crate::revision_reuse::can_reuse(&tx, repo, self, selected)? {
                return Ok(None);
            }
            clock.lap("revision.links.reuse_proof", self.files.len());
            let links = ResolvedLinks::read(&tx, project, &self.symbols)?;
            let repair = if repair_projection
                && let Ok(repository) = git::repository_key(repo.root())
                && let Ok(Some(proof)) =
                    crate::revision_reuse::index_certificate(&tx, project, &repository)
                && proof.trusted
            {
                Some(proof)
            } else {
                None
            };
            tx.commit()?;
            if let Some(proof) = repair {
                let _ = projection::store_graph(db, project, self, proof.inputs.source_fragments());
            }
            Ok(Some(links))
        })();
        let Ok(Some(links)) = reused else {
            clock.lap("revision.links.reuse_miss", 0);
            return None;
        };
        clock.lap(
            "revision.links.reuse_read",
            links.relations.len() + links.calls.len(),
        );
        Some(links)
    }

    fn resolve_links_in(&self, db: &Connection) -> Result<ResolvedLinks> {
        let mut timer = crate::IndexTimer::start();
        let project = "revision";
        let mut file_ids = BTreeMap::new();
        for (path, digest) in &self.files {
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, digest])?;
            file_ids.insert(path.clone(), db.last_insert_rowid());
        }
        self.index_manifests(db, &mut file_ids)?;
        for path in self.files.keys() {
            let Some(unit) = self.parsed.get(path) else {
                continue;
            };
            let file = file_ids[path];
            Self::index_unit(db, file, path, unit, Projection::Complete)?;
        }
        timer.lap("revision.links.transient_index", self.symbols.len());
        self.link_scratch(db, Projection::Complete)?;
        timer.lap("revision.links.transient_link", self.symbols.len());
        let links = ResolvedLinks::read(db, project, &self.symbols)?;
        timer.lap(
            "revision.links.read",
            links.relations.len() + links.calls.len(),
        );
        Ok(links)
    }

    fn index_manifests(&self, db: &Connection, file_ids: &mut BTreeMap<String, i64>) -> Result<()> {
        let project = "revision";
        for (manifest, src) in &self.manifests {
            let Some(path) = manifest.to_str() else {
                continue;
            };
            if file_ids.contains_key(path) {
                continue;
            }
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, src.len().to_string()])?;
            let file = db.last_insert_rowid();
            file_ids.insert(path.to_owned(), file);
            crate::go::record_module(db, file, manifest, src)?;
        }
        Ok(())
    }

    fn index_unit(
        db: &Connection,
        file: i64,
        path: &str,
        unit: &ParsedUnit,
        projection: Projection,
    ) -> Result<()> {
        crate::tree::record_package(db, file, unit.package.as_deref())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS code_impl(
                    file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
                    trait_name TEXT NOT NULL, type_name TEXT NOT NULL, line INTEGER NOT NULL,
                    PRIMARY KEY(file,trait_name,type_name,line));",
        )?;
        for item in &unit.impls {
            db.prepare_cached(
                "INSERT OR IGNORE INTO code_impl(file,trait_name,type_name,line) VALUES(?,?,?,?)",
            )?
            .execute(params![
                file,
                item.trait_name,
                item.type_name,
                item.line as i64
            ])?;
        }
        for binding in &unit.imports {
            db.prepare_cached(
                    "INSERT OR IGNORE INTO code_import(file,local,module,original,line) VALUES(?,?,?,?,?)",
                )?
                .execute(params![
                    file,
                    binding.local,
                    binding.module,
                    binding.original,
                    binding.line as i64
                ])?;
        }
        let ids = assign_ids(path, &unit.symbols);
        for (symbol, stable) in unit.symbols.iter().zip(ids) {
            db.prepare_cached(
                    "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash,similarity_sketch)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
                )?
                .execute(params![
                        file,
                        symbol.name,
                        symbol.qualified,
                        symbol.kind,
                        symbol.start as i64,
                        symbol.end as i64,
                        "",
                        "[]",
                        symbol.is_test,
                        stable,
                        symbol.signature,
                        symbol.body_hash,
                        symbol.similarity_sketch.as_ref().map(crate::similarity::Sketch::encode)
                    ],
                )?;
            let id = db.last_insert_rowid();
            for site in &symbol.calls {
                db.prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type,returned) VALUES(?,?,?,?,?,?,?,?)
                         ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
                    )?
                    .execute(params![
                        id,
                        site.name,
                        site.receiver,
                        site.line as i64,
                        site.col as i64,
                        site.inference,
                        site.inferred_type,
                        site.returned
                    ])?;
            }
            // The call linker reads definitions, imports and code_call.
            // Its code_rel branch only updates non-call sites.
            if projection == Projection::Complete {
                crate::relations::insert_sites(db, id, symbol)?;
            }
        }
        Ok(())
    }

    fn link_scratch(&self, db: &Connection, projection: Projection) -> Result<()> {
        let mut paths = PathDeps::default();
        for (manifest, src) in &self.manifests {
            paths.collect(manifest, src);
        }
        if projection == Projection::DiffCalls {
            return graph::link_diff_calls(db, "revision", &paths);
        }
        graph::link(db, "revision", &paths)?;
        Ok(())
    }

    fn apply_links(&mut self, links: ResolvedLinks) {
        let mut timer = crate::IndexTimer::start();
        links.apply(self);
        timer.lap("revision.links.apply", self.relations.len());
    }
}

fn transient_schema() -> String {
    // The transient index starts from raw parser sites. The relation
    // linker would immediately write 'unresolved'/0.0 to every site for
    // which it finds no target. Initialize those defaults in the scratch
    // schema to avoid that redundant rewrite. The shared linker still
    // sets resolved/other evidence, and the revision projection ignores
    // rows without targets. The persistent index schema is untouched.
    include_str!("schema.sql").replacen(
        "target INTEGER REFERENCES code_symbol ON DELETE SET NULL,\n resolution TEXT,\n confidence REAL,\n inference TEXT,",
        "target INTEGER REFERENCES code_symbol ON DELETE SET NULL,\n resolution TEXT DEFAULT 'unresolved',\n confidence REAL DEFAULT 0.0,\n inference TEXT,",
        1,
    )
}

/// Verify the persistent rows that a future localized linker will use.
/// Export equality alone can hide differences, e.g. an unresolved call's
/// receiver inference or an unmatched clone fingerprint. Compare per-column
/// call evidence and raw relation sites, including unresolved ones, using
/// stable identities rather than the database-specific row ids.
fn same_link_inputs(scratch: &Connection, live: &Connection, project: &str) -> Result<bool> {
    let queries = [
        "SELECT f.path,s.stable_id,s.name,s.qualified,s.kind,s.first_line,s.last_line,
                s.signature,s.body_hash,s.similarity_sketch,s.is_test
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 ORDER BY s.id",
        "SELECT f.path,i.local,i.module,i.original,i.line,t.path,
                i.target IS NOT NULL,t.project=?1
         FROM code_import i JOIN code_file f ON f.id=i.file
         LEFT JOIN code_file t ON t.id=i.target
         WHERE f.project=?1 ORDER BY f.id,i.rowid",
        "SELECT f.path,i.trait_name,i.type_name,i.line
         FROM code_impl i JOIN code_file f ON f.id=i.file
         WHERE f.project=?1 ORDER BY f.id,i.rowid",
        "SELECT f.path,p.package FROM code_package p JOIN code_file f ON f.id=p.file
         WHERE f.project=?1 ORDER BY f.id",
        "SELECT f.path,m.module FROM code_go_module m JOIN code_file f ON f.id=m.file
         WHERE f.project=?1 ORDER BY f.id",
        "SELECT s.stable_id,c.name,c.receiver,c.line,c.col,c.inference,c.inferred_type,
                c.returned,t.stable_id,c.target IS NOT NULL,tf.project=?1,
                c.resolution,c.confidence,fw.path,c.forwarded IS NOT NULL,fw.project=?1,
                d.path,c.declared IS NOT NULL,d.project=?1
         FROM code_call c JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file
         LEFT JOIN code_symbol t ON t.id=c.target LEFT JOIN code_file tf ON tf.id=t.file
         LEFT JOIN code_file fw ON fw.id=c.forwarded LEFT JOIN code_file d ON d.id=c.declared
         WHERE f.project=?1 ORDER BY s.id,c.name,c.receiver,c.line,c.col",
        "SELECT s.stable_id,r.kind,r.name,
                CASE WHEN r.resolution='return_flow' AND
                     r.receiver LIKE 'return:' || r.target || ':%'
                     THEN 'return:' || substr(r.receiver,length('return:' || r.target || ':')+1)
                     WHEN r.resolution='return_flow' AND r.receiver='await:' || r.target
                     THEN 'await:'
                     ELSE r.receiver END AS receiver_key,
                r.line,r.inference,r.inferred_type,r.returned,t.stable_id,
                r.target IS NOT NULL,tf.project=?1,
                CASE WHEN r.target IS NOT NULL OR r.resolution='return_flow' THEN r.resolution END,
                CASE WHEN r.target IS NOT NULL THEN r.confidence END,
                CASE WHEN r.resolution='return_flow' THEN
                    (r.receiver LIKE 'return:' || r.target || ':%' OR r.receiver='await:' || r.target)
                    ELSE 1 END
         FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         LEFT JOIN code_symbol t ON t.id=r.target LEFT JOIN code_file tf ON tf.id=t.file
         WHERE f.project=?1 ORDER BY s.id,r.kind,r.name,receiver_key,r.line,t.stable_id",
        // If several parent types contribute the same method, the override
        // linker keeps the first conflicting derived row. Check parent order
        // within each source separately from the unordered relation facts.
        "SELECT s.stable_id,r.kind,r.name,r.receiver,r.line,t.stable_id
         FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file JOIN code_symbol t ON t.id=r.target
         WHERE f.project=?1 AND r.kind IN ('IMPLEMENTS','EXTENDS','INHERITS')
         ORDER BY s.id,r.rowid",
    ];
    for query in queries {
        let mut expected = scratch.prepare(query)?;
        let mut actual = live.prepare(query)?;
        let columns = expected.column_count();
        let mut expected = expected.query(["revision"])?;
        let mut actual = actual.query([project])?;
        loop {
            match (expected.next()?, actual.next()?) {
                (None, None) => break,
                (Some(left), Some(right)) => {
                    for col in 0..columns {
                        use rusqlite::types::ValueRef;
                        let equal = match (left.get_ref(col)?, right.get_ref(col)?) {
                            (ValueRef::Real(a), ValueRef::Real(b)) => a.to_bits() == b.to_bits(),
                            (a, b) => a == b,
                        };
                        if !equal {
                            return Ok(false);
                        }
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

/// Link rows repeat stable IDs, relation kinds and site names many times.
/// Keep one copy of each distinct string while this temporary projection is
/// alive, and use compact keys for all lookup maps.
#[derive(Default)]
struct LinkStrings {
    ids: HashMap<Arc<str>, usize>,
    values: Vec<Arc<str>>,
}

impl LinkStrings {
    fn intern(&mut self, text: &str) -> usize {
        if let Some(&id) = self.ids.get(text) {
            return id;
        }
        let id = self.values.len();
        let value: Arc<str> = Arc::from(text);
        self.values.push(value.clone());
        self.ids.insert(value, id);
        id
    }

    fn id(&self, text: &str) -> Option<usize> {
        self.ids.get(text).copied()
    }

    fn text(&self, id: usize) -> &str {
        &self.values[id]
    }

    fn shared(&mut self, text: &str) -> Arc<str> {
        let id = self.intern(text);
        self.values[id].clone()
    }

    fn relation_key(
        &self,
        from: &str,
        kind: &str,
        line: usize,
        name: &str,
        receiver: &str,
    ) -> Option<RelationKey> {
        Some((
            self.id(from)?,
            self.id(kind)?,
            line,
            self.id(name)?,
            self.id(receiver)?,
        ))
    }

    fn call_key(&self, from: &str, line: usize, name: &str, receiver: &str) -> Option<CallKey> {
        Some((self.id(from)?, line, self.id(name)?, self.id(receiver)?))
    }

    fn import_key(&self, path: &str, line: usize) -> Option<ImportKey> {
        Some((self.id(path)?, line))
    }
}

type RelationKey = (usize, usize, usize, usize, usize);
type CallKey = (usize, usize, usize, usize);
type ImportKey = (usize, usize);

#[derive(Default)]
pub(crate) struct ResolvedLinks {
    strings: LinkStrings,
    similar: Vec<RevRelation>,
    returns: Vec<RevRelation>,
    overrides: Vec<RevRelation>,
    relations: HashMap<RelationKey, LinkTarget>,
    calls: HashMap<CallKey, Option<LinkTarget>>,
    imports: HashMap<ImportKey, Option<usize>>,
}

enum SiteTarget<'a> {
    Symbol(&'a LinkTarget),
    Import(usize),
}

pub(crate) enum ResolvedSiteTarget<'a> {
    Symbol {
        to: &'a str,
        resolution: &'a str,
        confidence: f64,
    },
    File(&'a str),
}

struct LinkTarget {
    id: usize,
    resolution: Option<usize>,
    confidence: Option<f64>,
}

/// A symbol's SQLite row ID can be translated once per graph read. Relation
/// and call rows then reuse interned IDs instead of joining and hashing stable
/// ID strings for every endpoint.
struct LinkSymbol {
    id: usize,
    canonical: usize,
    name: usize,
}

impl LinkTarget {
    fn exact_eq(&self, other: &Self, strings: &LinkStrings, other_strings: &LinkStrings) -> bool {
        strings.text(self.id) == other_strings.text(other.id)
            && self.resolution.map(|id| strings.text(id))
                == other.resolution.map(|id| other_strings.text(id))
            && self.confidence.map(f64::to_bits) == other.confidence.map(f64::to_bits)
    }

    fn apply(&self, strings: &LinkStrings, relation: &mut RevRelation) {
        relation.to_id = strings.text(self.id).to_owned();
        relation.resolution = self
            .resolution
            .map(|id| strings.text(id))
            .unwrap_or("resolved")
            .to_owned();
        relation.confidence = self.confidence.unwrap_or(0.0);
        relation.provenance = provenance::from_resolution(
            Some(relation.resolution.as_str()),
            Some(relation.confidence),
        );
    }
}

impl ResolvedLinks {
    fn unresolved_call(&mut self, relation: &RevRelation) -> UnresolvedCall {
        UnresolvedCall {
            from_id: self.strings.shared(&relation.from_id),
            line: relation.line,
            name: self.strings.shared(&relation.call_name),
            receiver: self.strings.shared(&relation.call_receiver),
            resolution: self.strings.shared(&relation.resolution),
        }
    }
    fn read(db: &Connection, project: &str, canonical_symbols: &[RevSymbol]) -> Result<Self> {
        let mut links = Self::default();
        // The transient linker assigns symbol ids starting at 1. Generated
        // return-flow receivers contain a numeric caller id, which must be
        // translated when reading the same site from a persistent index.
        let canonical_ids = canonical_symbols
            .iter()
            .enumerate()
            .map(|(i, symbol)| (symbol.id.as_str(), i + 1))
            .collect::<HashMap<_, _>>();
        let indexed_symbols = links.read_symbols(db, project, &canonical_ids)?;
        let all = (i64::MIN, i64::MAX);
        links.read_range(db, project, &indexed_symbols, all, all)?;
        links.sort_derived(&canonical_ids)?;
        Ok(links)
    }

    fn read_symbols(
        &mut self,
        db: &Connection,
        project: &str,
        canonical_ids: &HashMap<&str, usize>,
    ) -> Result<HashMap<i64, LinkSymbol>> {
        let mut stmt = db.prepare_cached(
            "SELECT s.id,s.stable_id,s.name FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=?1",
        )?;
        let mut rows = stmt.query([project])?;
        let mut indexed = HashMap::with_capacity(canonical_ids.len());
        while let Some(row) = rows.next()? {
            let stable = row.get_ref(1)?.as_str()?;
            let canonical = *canonical_ids
                .get(stable)
                .ok_or_else(|| anyhow::anyhow!("unknown canonical symbol"))?;
            indexed.insert(
                row.get(0)?,
                LinkSymbol {
                    id: self.strings.intern(stable),
                    canonical,
                    name: self.strings.intern(row.get_ref(2)?.as_str()?),
                },
            );
        }
        Ok(indexed)
    }

    fn read_calls(
        &mut self,
        db: &Connection,
        project: &str,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
        symbols: (i64, i64),
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT c.caller,c.line,c.name,c.receiver,c.target,c.resolution,c.confidence
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.caller BETWEEN ?2 AND ?3 ORDER BY c.col",
        )?;
        self.read_call_rows(
            stmt.query(params![project, symbols.0, symbols.1])?,
            indexed_symbols,
        )
    }

    fn read_range(
        &mut self,
        db: &Connection,
        project: &str,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
        symbols: (i64, i64),
        files: (i64, i64),
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_rel c JOIN code_symbol s ON s.id=c.src
             JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.src BETWEEN ?2 AND ?3 AND c.target IS NOT NULL ORDER BY c.target,c.rowid",
        )?;
        self.read_relation_rows(
            stmt.query(params![project, symbols.0, symbols.1])?,
            indexed_symbols,
        )?;
        self.read_calls(db, project, indexed_symbols, symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT f.path,i.line,t.path,t.project FROM code_import i
             JOIN code_file f ON f.id=i.file AND f.project=?1
             LEFT JOIN code_file t ON t.id=i.target
             WHERE i.file BETWEEN ?2 AND ?3 ORDER BY i.rowid",
        )?;
        self.read_import_rows(stmt.query(params![project, files.0, files.1])?, project)
    }

    /// Reuse the already-resolved sites of unchanged sources. Only read their
    /// globally derived relations, which are always emitted in canonical order.
    fn read_selected(
        db: &Connection,
        project: &str,
        canonical_symbols: &[RevSymbol],
        missing: &[i64],
    ) -> Result<Self> {
        let mut links = Self::default();
        let canonical_ids = canonical_symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i + 1))
            .collect::<HashMap<_, _>>();
        let indexed_symbols = links.read_symbols(db, project, &canonical_ids)?;
        let missing = serde_json::to_string(missing)?;
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_symbol s JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             JOIN code_rel c ON c.src=s.id
             WHERE s.file IN (SELECT value FROM json_each(?2)) AND c.target IS NOT NULL
             ORDER BY c.target,c.rowid",
        )?;
        links.read_relation_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        // Sources with cached sites still contribute global derived edges.
        // Their relation keys are disjoint from the missing-source query.
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_rel c INDEXED BY code_rel_by_kind
             JOIN code_symbol s ON s.id=c.src JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.kind IN ('SIMILAR_TO','OVERRIDES','DATA_FLOWS') AND c.target IS NOT NULL
             AND s.file NOT IN (SELECT value FROM json_each(?2)) ORDER BY c.target,c.rowid",
        )?;
        links.read_relation_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT c.caller,c.line,c.name,c.receiver,c.target,c.resolution,c.confidence
             FROM code_symbol s JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             JOIN code_call c ON c.caller=s.id WHERE s.file IN (SELECT value FROM json_each(?2)) ORDER BY c.col",
        )?;
        links.read_call_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT f.path,i.line,t.path,t.project FROM code_import i
             JOIN code_file f ON f.id=i.file AND f.project=?1 LEFT JOIN code_file t ON t.id=i.target
             WHERE i.file IN (SELECT value FROM json_each(?2)) ORDER BY i.rowid",
        )?;
        links.read_import_rows(stmt.query(params![project, missing])?, project)?;
        links.sort_derived(&canonical_ids)?;
        Ok(links)
    }

    fn read_relation_rows(
        &mut self,
        mut rows: rusqlite::Rows<'_>,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
    ) -> Result<()> {
        while let Some(row) = rows.next()? {
            let from = indexed_symbols
                .get(&row.get::<_, i64>(0)?)
                .ok_or_else(|| anyhow::anyhow!("unknown relation source"))?;
            let target = indexed_symbols
                .get(&row.get::<_, i64>(1)?)
                .ok_or_else(|| anyhow::anyhow!("unknown or cross-project relation target"))?;
            let kind = row.get_ref(2)?.as_str()?;
            let line = row.get::<_, i64>(3)? as usize;
            let name = row.get_ref(4)?.as_str()?;
            let mut receiver = std::borrow::Cow::Borrowed(row.get_ref(5)?.as_str()?);
            let resolution = row.get_ref(6)?.as_str_or_null()?;
            let confidence: Option<f64> = row.get(7)?;
            if resolution == Some("return_flow") {
                let id = target.canonical;
                if let Some((_, col)) = receiver
                    .strip_prefix("return:")
                    .and_then(|site| site.split_once(':'))
                {
                    receiver = format!("return:{id}:{col}").into();
                } else if receiver.starts_with("await:") {
                    receiver = format!("await:{id}").into();
                } else {
                    anyhow::bail!("unknown return-flow receiver");
                }
            }
            let derived = match (kind, resolution) {
                ("SIMILAR_TO", _) => Some((
                    &mut self.similar,
                    "body_hash",
                    0.95,
                    self.strings.text(from.name).to_owned(),
                )),
                ("DATA_FLOWS", Some("return_flow")) => Some((
                    &mut self.returns,
                    "body_hash",
                    0.95,
                    self.strings.text(from.name).to_owned(),
                )),
                ("OVERRIDES", _) => Some((&mut self.overrides, "derived", 0.85, name.to_owned())),
                _ => None,
            };
            if let Some((relations, default_resolution, default_confidence, call_name)) = derived {
                let resolution = resolution.unwrap_or(default_resolution);
                let confidence = confidence.unwrap_or(default_confidence);
                relations.push(RevRelation {
                    from_id: self.strings.text(from.id).to_owned(),
                    to_id: self.strings.text(target.id).to_owned(),
                    kind: kind.to_owned(),
                    line,
                    provenance: provenance::from_resolution(Some(resolution), Some(confidence)),
                    resolution: resolution.to_owned(),
                    confidence,
                    call_name,
                    call_receiver: receiver.to_string(),
                });
            }
            // Preserve every original key, including generated rows used by
            // exact certificate comparison, without copying stable IDs per edge.
            let strings = &mut self.strings;
            let key = (
                from.id,
                strings.intern(kind),
                line,
                strings.intern(name),
                strings.intern(&receiver),
            );
            let target = LinkTarget {
                id: target.id,
                resolution: resolution.map(|value| strings.intern(value)),
                confidence,
            };
            self.relations.insert(key, target);
        }
        Ok(())
    }

    fn read_call_rows(
        &mut self,
        mut rows: rusqlite::Rows<'_>,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
    ) -> Result<()> {
        while let Some(row) = rows.next()? {
            let strings = &mut self.strings;
            let caller = indexed_symbols
                .get(&row.get::<_, i64>(0)?)
                .ok_or_else(|| anyhow::anyhow!("unknown call source"))?;
            let key = (
                caller.id,
                row.get::<_, i64>(1)? as usize,
                strings.intern(row.get_ref(2)?.as_str()?),
                strings.intern(row.get_ref(3)?.as_str()?),
            );
            let target = if let Some(id) = row.get::<_, Option<i64>>(4)? {
                let symbol = indexed_symbols
                    .get(&id)
                    .ok_or_else(|| anyhow::anyhow!("unknown or cross-project call target"))?;
                Some(LinkTarget {
                    id: symbol.id,
                    resolution: row
                        .get_ref(5)?
                        .as_str_or_null()?
                        .map(|value| strings.intern(value)),
                    confidence: row.get(6)?,
                })
            } else {
                None
            };
            // Raw call sites include the column, while RevRelation does not.
            // Preserve the linker's last-site-wins semantics for same-line calls.
            self.calls.insert(key, target);
        }
        Ok(())
    }

    fn read_import_rows(&mut self, mut rows: rusqlite::Rows<'_>, project: &str) -> Result<()> {
        while let Some(row) = rows.next()? {
            let target = row.get_ref(2)?.as_str_or_null()?;
            if target.is_some() {
                anyhow::ensure!(row.get_ref(3)?.as_str()? == project, "cross-project import");
            }
            let strings = &mut self.strings;
            let key = (
                strings.intern(row.get_ref(0)?.as_str()?),
                row.get::<_, i64>(1)? as usize,
            );
            self.imports
                .insert(key, target.map(|value| strings.intern(value)));
        }
        Ok(())
    }

    fn sort_derived(&mut self, canonical_ids: &HashMap<&str, usize>) -> Result<()> {
        // Generated rows may retain their original SQLite rowids through
        // incremental reconciliation. Make their order independent of those
        // mutable ids, retaining the raw AST site order in the graph.
        for derived in [&mut self.similar, &mut self.returns, &mut self.overrides] {
            if derived.iter().any(|relation| {
                !canonical_ids.contains_key(relation.from_id.as_str())
                    || !canonical_ids.contains_key(relation.to_id.as_str())
            }) {
                anyhow::bail!("derived relation has an unknown canonical endpoint");
            }
            derived.sort_unstable_by(|a, b| {
                let key = |relation: &RevRelation| {
                    (
                        canonical_ids[relation.to_id.as_str()],
                        canonical_ids[relation.from_id.as_str()],
                    )
                };
                key(a)
                    .cmp(&key(b))
                    .then_with(|| a.call_name.cmp(&b.call_name))
                    .then_with(|| a.call_receiver.cmp(&b.call_receiver))
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| a.resolution.cmp(&b.resolution))
                    .then_with(|| a.confidence.total_cmp(&b.confidence))
            });
        }
        Ok(())
    }

    fn exact_eq(&self, other: &Self) -> bool {
        let same_derived = |left: &[RevRelation], right: &[RevRelation]| {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(a, b)| a == b && a.confidence.to_bits() == b.confidence.to_bits())
        };
        same_derived(&self.similar, &other.similar)
            && same_derived(&self.returns, &other.returns)
            && same_derived(&self.overrides, &other.overrides)
            && self.relations.len() == other.relations.len()
            && self.calls.len() == other.calls.len()
            && self.imports.len() == other.imports.len()
            // Interned numbers are local to each read. Match by content;
            // persistent row order and transient row order may differ.
            && self.relations.iter().all(|(&(from, kind, line, name, receiver), target)| {
                let strings = &self.strings;
                other.strings.relation_key(strings.text(from), strings.text(kind), line, strings.text(name), strings.text(receiver))
                    .and_then(|key| other.relations.get(&key))
                    .is_some_and(|value| target.exact_eq(value, strings, &other.strings))
            })
            && self.calls.iter().all(|(&(from, line, name, receiver), target)| {
                let strings = &self.strings;
                other.strings.call_key(strings.text(from), line, strings.text(name), strings.text(receiver))
                    .and_then(|key| other.calls.get(&key))
                    .is_some_and(|value| match (target, value) {
                        (Some(a), Some(b)) => a.exact_eq(b, strings, &other.strings),
                        (None, None) => true,
                        _ => false,
                    })
            })
            && self.imports.iter().all(|(&(path, line), target)| {
                other.strings.import_key(self.strings.text(path), line).and_then(|key| other.imports.get(&key))
                    .is_some_and(|value| target.map(|id| self.strings.text(id)) == value.map(|id| other.strings.text(id)))
            })
    }

    fn lookup_target(
        &self,
        kind: &str,
        relation: impl FnOnce() -> Option<RelationKey>,
        call: impl FnOnce() -> Option<CallKey>,
        import: impl FnOnce() -> Option<ImportKey>,
    ) -> Option<SiteTarget<'_>> {
        match kind {
            "USES_TYPE"
            | "PARAM_TYPE"
            | "RETURNS_TYPE"
            | "IMPLEMENTS"
            | "EXTENDS"
            | "INHERITS"
            | "READS_FIELD"
            | "WRITES_FIELD"
            | "ACCESSES"
            | "CONSTRUCTS"
            | "ASYNC_CALLS"
            | "DATA_FLOWS"
            | "RESOURCE_DEPENDS_ON"
            | "TESTS" => self.relations.get(&relation()?).map(SiteTarget::Symbol),
            "CALLS" => self.calls.get(&call()?)?.as_ref().map(SiteTarget::Symbol),
            "IMPORTS" => self.imports.get(&import()?)?.map(SiteTarget::Import),
            _ => None,
        }
    }

    fn apply_relation(&self, relation: &mut RevRelation) {
        let target = self.lookup_target(
            &relation.kind,
            || {
                self.strings.relation_key(
                    &relation.from_id,
                    &relation.kind,
                    relation.line,
                    &relation.call_name,
                    &relation.call_receiver,
                )
            },
            || {
                self.strings.call_key(
                    &relation.from_id,
                    relation.line,
                    &relation.call_name,
                    &relation.call_receiver,
                )
            },
            || {
                self.strings
                    .import_key(relation.from_id.trim_start_matches("file:"), relation.line)
            },
        );
        match target {
            Some(SiteTarget::Symbol(target)) => target.apply(&self.strings, relation),
            Some(SiteTarget::Import(id)) => {
                relation.to_id = format!("file:{}", self.strings.text(id));
                relation.resolution = "import_resolved".into();
                relation.confidence = 1.0;
                relation.provenance = Provenance::Extracted;
            }
            None => {}
        }
    }

    pub(crate) fn packed_ids(&self, value: &str) -> (Option<usize>, Option<usize>) {
        (
            self.strings.id(value),
            self.strings.id(value.trim_start_matches("file:")),
        )
    }

    pub(crate) fn packed_target(
        &self,
        kind: &str,
        line: usize,
        ids: [Option<usize>; 5],
    ) -> Option<ResolvedSiteTarget<'_>> {
        let [from, kind_id, name, receiver, import] = ids;
        match self.lookup_target(
            kind,
            || Some((from?, kind_id?, line, name?, receiver?)),
            || Some((from?, line, name?, receiver?)),
            || Some((import?, line)),
        )? {
            SiteTarget::Symbol(target) => Some(ResolvedSiteTarget::Symbol {
                to: self.strings.text(target.id),
                resolution: target
                    .resolution
                    .map(|id| self.strings.text(id))
                    .unwrap_or("resolved"),
                confidence: target.confidence.unwrap_or(0.0),
            }),
            SiteTarget::Import(id) => Some(ResolvedSiteTarget::File(self.strings.text(id))),
        }
    }

    pub(crate) fn unresolved_site(
        &mut self,
        from: &str,
        line: usize,
        name: &str,
        receiver: &str,
        resolution: &str,
    ) -> UnresolvedCall {
        UnresolvedCall {
            from_id: self.strings.shared(from),
            line,
            name: self.strings.shared(name),
            receiver: self.strings.shared(receiver),
            resolution: self.strings.shared(resolution),
        }
    }

    fn append_derived(&mut self, graph: &mut RevisionGraph) {
        for mut relation in std::mem::take(&mut self.similar)
            .into_iter()
            .chain(std::mem::take(&mut self.returns))
        {
            self.apply_relation(&mut relation);
            if keep_relation(&relation) {
                graph.relations.push(relation);
            }
        }
        graph
            .relations
            .extend(self.overrides.drain(..).filter(keep_relation));
    }

    fn apply(mut self, graph: &mut RevisionGraph) {
        for relation in &mut graph.relations {
            self.apply_relation(relation);
        }
        graph.relations.retain(keep_relation);
        self.append_derived(graph);
    }
}

fn keep_relation(relation: &RevRelation) -> bool {
    keep_site(&relation.to_id, &relation.kind, &relation.resolution)
}

pub(crate) fn keep_site(to: &str, kind: &str, resolution: &str) -> bool {
    !to.starts_with("unresolved:") || kind != "CALLS" && resolution != graph::CONSTRUCTOR_CANDIDATE
}

#[cfg(test)]
mod index_parse_tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn link_results_keep_duplicate_sites_and_their_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT);
             INSERT INTO code_file VALUES (1,'project');
             CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,file INTEGER);
             INSERT INTO code_symbol VALUES (1,1),(2,1),(3,1);
             CREATE TABLE code_call(caller,line,name,receiver,target,resolution,confidence,col);
             INSERT INTO code_call VALUES
                (1,7,'linked','',2,'import',0.9,1),
                (1,7,'linked','',3,'name',0.7,2),
                (1,7,'unresolved','',2,'import',0.9,1),
                (1,7,'unresolved','',NULL,NULL,NULL,2);",
        )?;
        let call = |name: &str| RevRelation {
            from_id: "caller".into(),
            to_id: format!("unresolved::{name}"),
            kind: "CALLS".into(),
            line: 7,
            resolution: "unresolved".into(),
            confidence: 0.0,
            provenance: Provenance::Ambiguous,
            call_name: name.into(),
            call_receiver: String::new(),
        };
        let mut edges = [call("linked"), call("unresolved"), call("linked")];
        let mut links = ResolvedLinks::default();
        let symbols = [(1, "caller"), (2, "first"), (3, "last")]
            .into_iter()
            .map(|(row, name)| {
                let id = links.strings.intern(name);
                (
                    row,
                    LinkSymbol {
                        id,
                        canonical: id,
                        name: id,
                    },
                )
            })
            .collect();
        links.read_calls(&db, "project", &symbols, (1, 3))?;
        for edge in &mut edges {
            links.apply_relation(edge);
        }
        assert_eq!(
            edges.each_ref().map(|edge| edge.to_id.as_str()),
            ["last", "unresolved::unresolved", "last"]
        );
        assert_eq!(edges[0].resolution, "name");
        assert_eq!(edges[2].confidence, 0.7);
        assert_eq!(edges[1].provenance, Provenance::Ambiguous);
        Ok(())
    }

    #[test]
    fn parse_cache_evicts_by_bytes_without_invalidating_active_units() {
        let mut cache = ParseCache::default();
        let first = Arc::new(ParsedUnit::default());
        let second = Arc::new(ParsedUnit::default());
        let key = |name: &str| ("rs".to_owned(), name.to_owned());
        cache.insert(key("first"), first.clone(), 40, 64);
        cache.insert(key("second"), second.clone(), 40, 64);
        assert!(!cache.entries.contains_key(&key("first")));
        assert_eq!(cache.bytes, 40);
        assert!(Arc::ptr_eq(&cache.entries[&key("second")].unit, &second));
        assert_eq!(Arc::strong_count(&first), 1);
        cache.insert(key("oversize"), first.clone(), 80, 64);
        assert!(!cache.entries.contains_key(&key("oversize")));
        assert_eq!(cache.bytes, 40);
    }

    #[test]
    fn transient_schema_defaults_only_raw_relation_evidence() -> Result<()> {
        let db = Connection::open_in_memory()?;
        memora_storage::apply_sql(&db, &transient_schema())?;
        let default_value = |table: &str, column: &str| {
            db.query_row(
                "SELECT dflt_value FROM pragma_table_info(?1) WHERE name=?2",
                [table, column],
                |row| row.get::<_, Option<String>>(0),
            )
        };
        assert_eq!(
            default_value("code_rel", "resolution")?.as_deref(),
            Some("'unresolved'")
        );
        assert_eq!(
            default_value("code_rel", "confidence")?.as_deref(),
            Some("0.0")
        );
        assert_eq!(default_value("code_call", "resolution")?, None);
        assert_eq!(default_value("code_call", "confidence")?, None);
        Ok(())
    }

    #[test]
    fn index_projection_preserves_graph_parse_facts() -> Result<()> {
        for (path, source) in [
            (
                "lib.rs",
                "struct Worker { value: i32 }\nimpl Worker { fn read(&self) -> i32 { self.value } }\n#[test]\nfn test_worker() { assert_eq!(Worker { value: 1 }.read(), 1); }\n",
            ),
            (
                "app.py",
                "from dataclasses import dataclass\n@dataclass\nclass Worker:\n    value: int\n    def read(self):\n        return self.value\ndef run(worker: Worker):\n    return worker.read()\n",
            ),
            (
                "app.tsx",
                "import { useState } from 'react';\nexport function App() { const [count] = useState(0); return <div>{count}</div>; }\n",
            ),
            (
                "app.ts",
                "export class Worker { value = 1; read(): number { return this.value; } }\nexport async function run(w: Worker) { return await w.read(); }\n",
            ),
            (
                "app.go",
                "package app\nimport \"fmt\"\ntype Worker struct { Value int }\nfunc (w *Worker) Read() int { fmt.Println(w.Value); return w.Value }\n",
            ),
            (
                "Worker.java",
                "package sample;\nclass Worker implements Runnable { public void run() { helper(); } void helper() {} }\n",
            ),
            (
                "worker.kt",
                "class Worker { fun work() = helper() }\nfun helper() = 1\n",
            ),
            (
                "ledger.c",
                "int helper(void) { return 1; }\nint run(void) { return helper(); }\n",
            ),
            (
                "worker.sql",
                "CREATE TABLE account (id int);\nCREATE VIEW current AS SELECT id FROM account;\n",
            ),
            (
                "ledger.cob",
                "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. LEDGER.\n       PROCEDURE DIVISION.\n       MAIN.\n           PERFORM HELPER.\n       HELPER.\n           GOBACK.\n",
            ),
            ("dispatch.sh", "helper() { echo ok; }\nrun() { helper; }\n"),
            (
                "ledger.cue",
                include_str!("../tests/fixtures/cue/ledger.cue"),
            ),
            (
                "ledger.pl",
                include_str!("../tests/fixtures/perl/Ledger.pl"),
            ),
        ] {
            let index = parse_one(path, source, ExtractMode::Index)?;
            let projected = ParsedUnit::from(crate::tree::ParsedFile {
                digest: crate::digest(source),
                symbols: index.symbols,
                imports: index.imports,
                impls: index.impls,
                package: index.package,
            });
            let expected = parse_one(path, source, ExtractMode::Graph)?;
            assert!(!expected.symbols.is_empty(), "{path}");
            assert_eq!(projected.symbols, expected.symbols, "{path}");
            assert_eq!(projected.imports, expected.imports, "{path}");
            assert_eq!(projected.impls, expected.impls, "{path}");
            assert_eq!(projected.package, expected.package, "{path}");
        }
        Ok(())
    }

    #[test]
    fn revision_reuses_exact_indexed_blobs_and_reparses_dirty_sources() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let nested = root.join("nested");
        fs::create_dir(&nested)?;
        let clean = "pub fn stable_revision_blob_cache_target_20261221() -> i32 { 1 }\n";
        let committed = "mod shared;\nfn stable_revision_blob_cache_caller_20261221() { shared::stable_revision_blob_cache_target_20261221(); }\n";
        let dirty = "fn dirty_revision_blob_cache_caller_20261221() {}\n";
        fs::write(nested.join("shared.rs"), clean)?;
        fs::write(nested.join("lib.rs"), committed)?;
        let git = |args: &[&str]| -> Result<()> {
            anyhow::ensure!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success(),
                "git {args:?}"
            );
            Ok(())
        };
        git(&["init", "-q"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "user.name", "Test"])?;
        git(&["add", "."])?;
        git(&["-c", "commit.gpgsign=false", "commit", "-qm", "initial"])?;
        fs::write(nested.join("lib.rs"), dirty)?;

        let db = Connection::open_in_memory()?;
        crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
        let repo = GitRepo::open(nested.to_str().unwrap())?;
        let repository = git::repository_key(repo.root())?;
        assert!(crate::blob::load_exact(&db, &repository, "shared.rs", clean)?.is_some());
        assert!(crate::blob::load_exact(&db, &repository, "lib.rs", committed)?.is_none());
        assert!(crate::blob::load_exact(&db, &repository, "lib.rs", dirty)?.is_some());

        let rev = repo.resolve("HEAD")?;
        let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let graph = RevisionGraph::load_selected(
            &repo,
            &rev,
            Some(&db),
            &selected,
            RevisionDepth::Resolved,
        )?;
        // The exact unchanged product was read from the working index, while
        // the dirty file needed a fresh revision parse. Neither global nor
        // committed cache contains these distinct fixture bytes beforehand.
        assert!(revcache::load(&db, "rs", &revcache::digest(clean))?.is_none());
        assert!(revcache::load(&db, "rs", &revcache::digest(committed))?.is_some());
        assert!(
            graph
                .symbols
                .iter()
                .all(|symbol| !symbol.name.starts_with("dirty_"))
        );
        assert_eq!(graph.files["shared.rs"], revcache::digest(clean));
        assert_eq!(graph.files["lib.rs"], revcache::digest(committed));
        assert!(graph.relations.iter().any(|edge| {
            edge.kind == "CALLS"
                && edge
                    .from_id
                    .contains("stable_revision_blob_cache_caller_20261221")
                && edge
                    .to_id
                    .contains("stable_revision_blob_cache_target_20261221")
        }));
        Ok(())
    }

    #[test]
    fn indexed_payload_batch_reparses_corrupt_entries_and_reuses_duplicates() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let valid = "fn indexed_payload_batch_valid_20261221() -> i32 { 41 }\n";
        let invalid = "fn indexed_payload_batch_invalid_20261221() -> i32 { 42 }\n";
        let mismatch = "fn indexed_payload_batch_mismatch_20261221() -> i32 { 43 }\n";
        let blobs = BTreeMap::from([
            ("a.rs".to_owned(), valid.to_owned()),
            ("b.rs".to_owned(), invalid.to_owned()),
            ("c.rs".to_owned(), mismatch.to_owned()),
            ("d.rs".to_owned(), valid.to_owned()),
        ]);
        for (path, source) in &blobs {
            fs::write(root.join(path), source)?;
        }
        init_repo(&root)?;
        let db = Connection::open_in_memory()?;
        crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
        db.execute(
            "UPDATE code_blob SET payload=? WHERE digest=?",
            params![b"invalid json".as_slice(), crate::digest(invalid)],
        )?;
        db.execute(
            "UPDATE code_blob SET payload=CAST(json_set(CAST(payload AS TEXT),'$.digest','wrong') AS BLOB) WHERE digest=?",
            [crate::digest(mismatch)],
        )?;
        let repository = git::repository_key(&root)?;
        let units = parse_many(&blobs, Some(&db), Some(&repository), ExtractMode::Graph)?;
        for (path, source) in &blobs {
            let expected = parse_one(path, source, ExtractMode::Graph)?;
            assert_eq!(units[path].symbols, expected.symbols, "{path}");
            assert_eq!(units[path].imports, expected.imports, "{path}");
        }
        assert!(Arc::ptr_eq(&units["a.rs"], &units["d.rs"]));
        assert!(revcache::load(&db, "rs", &revcache::digest(valid))?.is_none());
        assert!(revcache::load(&db, "rs", &revcache::digest(invalid))?.is_some());
        assert!(revcache::load(&db, "rs", &revcache::digest(mismatch))?.is_some());
        Ok(())
    }

    #[test]
    fn batched_revision_matches_full_projection_across_file_boundaries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(root.join("api.py"), "def target():\n    return 7\n")?;
        for i in 0..512 {
            fs::write(
                root.join(format!("m{i:03}.py")),
                format!(
                    "from api import target\ndef call_{i}(x):\n    target(); target()\n    x.unknown()\n    return target()\n"
                ),
            )?;
        }
        init_repo(&root)?;
        let repo = GitRepo::open(root.to_str().unwrap())?;
        let rev = repo.resolve("HEAD")?;
        let paths = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &paths, RevisionDepth::Resolved)?;
        let partial = RevisionGraph::for_diff(&repo, &rev, None)?;
        assert!(
            partial.relations.iter().eq(expected
                .relations
                .iter()
                .filter(|edge| edge.kind == "CALLS"))
        );
        assert!(partial.unresolved_calls.is_empty());
        let db = Connection::open_in_memory()?;
        let check = |actual: RevisionGraph| -> Result<()> {
            assert_eq!(actual.files, expected.files);
            assert_eq!(actual.externals, expected.externals);
            assert_eq!(actual.relations, expected.relations);
            assert_eq!(
                serde_json::to_value(&actual.symbols)?,
                serde_json::to_value(&expected.symbols)?
            );
            assert!(!actual.unresolved_calls.is_empty());
            assert_eq!(
                serde_json::to_value(&actual.unresolved_calls)?,
                serde_json::to_value(&expected.unresolved_calls)?
            );
            Ok(())
        };
        for cache in [None, Some(&db), Some(&db)] {
            check(RevisionGraph::load_selected_for_cache(
                &repo,
                &rev,
                cache,
                &paths,
                RevisionDepth::Resolved,
            )?)?;
        }
        // After indexing the same large revision, the cache loader must
        // prefer trusted source projections to the cold batched linker.
        crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
        check(RevisionGraph::load_selected_for_cache(
            &repo,
            &rev,
            Some(&db),
            &paths,
            RevisionDepth::Resolved,
        )?)?;
        let blobs = repo.tree_blobs(&rev, &paths.source)?;
        let projected = RevisionGraph::try_project(&db, &repo, &blobs, &[])?
            .expect("certified projection for the indexed revision");
        check(projected)?;
        Ok(())
    }

    fn init_repo(root: &Path) -> Result<()> {
        let git = |args: &[&str]| -> Result<()> {
            anyhow::ensure!(
                Command::new("git")
                    .current_dir(root)
                    .args(args)
                    .status()?
                    .success(),
                "git {args:?}"
            );
            Ok(())
        };
        git(&["init", "-q"])?;
        git(&["config", "user.email", "test@example.invalid"])?;
        git(&["config", "user.name", "Test"])?;
        git(&["add", "."])?;
        git(&["-c", "commit.gpgsign=false", "commit", "-qm", "initial"])
    }

    #[test]
    fn revision_reuses_resolved_index_rows_with_full_relation_parity() -> Result<()> {
        let other = tempfile::tempdir()?;
        let other_root = other.path().canonicalize()?;
        fs::write(other_root.join("lib.rs"), "fn unrelated() {}\n")?;
        init_repo(&other_root)?;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("lib.rs"),
            "mod worker;\nuse worker::{helper, second};\nfn caller() -> i32 { helper(); helper() }\nfn probe() -> i32 { second() }\n",
        )?;
        fs::write(
            root.join("worker.rs"),
            "pub fn helper() -> i32 { 1 }\npub fn second() -> i32 { 1 }\ntrait Read { fn read(&self) -> i32; }\nstruct Worker { value: i32 }\nimpl Read for Worker { fn read(&self) -> i32 { self.value } }\n",
        )?;
        fs::write(root.join("README.md"), "# Worker\n")?;
        init_repo(&root)?;
        let db = Connection::open_in_memory()?;
        // The persistent symbol and file ids belong to a multi-project DB,
        // and hence differ from the transient revision database's ids.
        crate::CodeIndex::new(&db, other_root.to_str().unwrap()).refresh()?;
        crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
        let repo = GitRepo::open(root.to_str().unwrap())?;
        let rev = repo.resolve("HEAD")?;
        let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        let mut raw = RevisionGraph::default();
        raw.add_blobs(
            repo.tree_blobs(&rev, &selected.source)?,
            Some(&db),
            &repo,
            ExtractMode::Graph,
        )?;
        raw.manifests = repo
            .tree_blobs(&rev, &selected.manifests)?
            .into_iter()
            .map(|(path, text)| (PathBuf::from(path), text))
            .collect();
        let mut old_schema = raw.clone();
        let mut scratch = Connection::open_in_memory()?;
        memora_storage::apply_sql(&scratch, include_str!("schema.sql"))?;
        let tx = scratch.transaction()?;
        let old_links = old_schema.resolve_links_in(&tx)?;
        tx.commit()?;
        old_schema.apply_links(old_links);
        let reused = raw
            .try_reuse_links(&db, &repo, &selected)
            .expect("certified links");
        raw.apply_links(reused);
        let compare = |actual: &RevisionGraph| -> Result<()> {
            assert_eq!(actual.files, expected.files);
            assert_eq!(actual.externals, expected.externals);
            assert_eq!(actual.manifests, expected.manifests);
            assert_eq!(
                serde_json::to_value(&actual.symbols)?,
                serde_json::to_value(&expected.symbols)?
            );
            assert_eq!(
                serde_json::to_value(&actual.relations)?,
                serde_json::to_value(&expected.relations)?
            );
            Ok(())
        };
        compare(&old_schema)?;
        compare(&raw)?;
        compare(&RevisionGraph::load_selected(
            &repo,
            &rev,
            Some(&db),
            &selected,
            RevisionDepth::Resolved,
        )?)?;
        assert!(
            expected
                .relations
                .iter()
                .any(|r| r.resolution == "return_flow")
        );
        assert!(expected.relations.iter().any(|r| r.kind == "CALLS"));
        assert!(expected.relations.iter().any(|r| r.kind == "IMPORTS"));

        // A numeric target from another project must never be accepted even
        // when it points to an existing symbol in the same database.
        let foreign: i64 = db.query_row(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [other_root.to_str().unwrap()],
            |row| row.get(0),
        )?;
        let project = root.to_str().unwrap();
        for sql in [
            "UPDATE code_rel SET target=?1 WHERE rowid=(SELECT c.rowid FROM code_rel c
             JOIN code_symbol s ON s.id=c.src JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND c.target IS NOT NULL LIMIT 1)",
            "UPDATE code_call SET target=?1 WHERE rowid=(SELECT c.rowid FROM code_call c
             JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND c.target IS NOT NULL LIMIT 1)",
        ] {
            let tx = db.unchecked_transaction()?;
            assert_eq!(tx.execute(sql, params![foreign, project])?, 1);
            assert!(ResolvedLinks::read(&tx, project, &expected.symbols).is_err());
            tx.rollback()?;
        }

        fs::write(root.join("worker.rs"), "pub fn changed() {}\n")?;
        crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
        let mut dirty = RevisionGraph::default();
        dirty.add_blobs(
            repo.tree_blobs(&rev, &selected.source)?,
            Some(&db),
            &repo,
            ExtractMode::Graph,
        )?;
        assert!(dirty.try_reuse_links(&db, &repo, &selected).is_none());
        compare(&RevisionGraph::load_selected(
            &repo,
            &rev,
            Some(&db),
            &selected,
            RevisionDepth::Resolved,
        )?)?;
        Ok(())
    }

    #[test]
    fn resolved_chunks_reuse_unchanged_sources_and_group_exact_sites() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("main.py"),
            "import os\nfrom helper import work\ndef entry():\n    return work()\n",
        )?;
        fs::write(root.join("helper.py"), "def work():\n    return 1\n")?;
        fs::write(
            root.join("unrelated.py"),
            "def isolated(x):\n    return x\n",
        )?;
        init_repo(&root)?;
        let project = root.to_str().unwrap();
        let db = Connection::open_in_memory()?;
        let index = crate::CodeIndex::new(&db, project);
        let repo = GitRepo::open(project)?;
        index.refresh()?;

        let check = |graph: &RevisionGraph, studio: bool| -> Result<()> {
            let paths = crate::RevisionPathRules::default().select(&repo, &graph.rev)?;
            let mut expected = RevisionGraph::load_selected(
                &repo,
                &graph.rev,
                None,
                &paths,
                RevisionDepth::Resolved,
            )?;
            if studio {
                expected
                    .relations
                    .retain(crate::revision_cache::studio_edge);
                expected.unresolved_calls.clear();
                expected.externals.clear();
            }
            assert_eq!(graph.files, expected.files);
            assert_eq!(graph.symbols, expected.symbols);
            assert_eq!(graph.relations, expected.relations);
            assert_eq!(graph.externals, expected.externals);
            assert_eq!(
                serde_json::to_vec(&graph.unresolved_calls)?,
                serde_json::to_vec(&expected.unresolved_calls)?
            );
            let full = index
                .architecture_graph(graph, crate::architecture::ArchitectureOptions::default())?;
            let grouped = index.architecture_graph_for_studio(
                graph,
                crate::architecture::ArchitectureOptions::default(),
            )?;
            assert_eq!(full.topology_hash, grouped.topology_hash);
            assert_eq!(full.dependencies, grouped.dependencies);
            let mut sites = BTreeMap::<(usize, usize), (usize, Vec<usize>)>::new();
            for group in graph.relation_groups().expect("resolved chunks") {
                for pair in &group.symbols {
                    let entry = sites.entry((pair.from, pair.to)).or_default();
                    entry.0 += pair.calls;
                    entry
                        .1
                        .extend(pair.sites.iter().map(|site| group.offset + site));
                }
            }
            let ids = graph
                .symbols
                .iter()
                .enumerate()
                .map(|(i, s)| (s.id.as_str(), i))
                .collect::<HashMap<_, _>>();
            let mut expected_sites = BTreeMap::<(usize, usize), (usize, Vec<usize>)>::new();
            for (i, r) in expected.relations.iter().enumerate() {
                if !matches!(r.kind.as_str(), "DEFINES" | "CONTAINS")
                    && let (Some(&a), Some(&b)) =
                        (ids.get(r.from_id.as_str()), ids.get(r.to_id.as_str()))
                {
                    let entry = expected_sites.entry((a, b)).or_default();
                    entry.0 += usize::from(r.kind == "CALLS");
                    entry.1.push(i);
                }
            }
            assert_eq!(sites, expected_sites);
            Ok(())
        };
        let checksums = || -> Result<BTreeMap<String, Vec<u8>>> {
            Ok(db.prepare("SELECT f.path,r.checksum FROM code_graph_resolved r JOIN code_file f ON f.id=r.file WHERE f.project=?")?.query_map([project],|r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
        };
        let original = index.load_revision("HEAD")?;
        check(&original, false)?;
        assert!(
            original
                .relations
                .iter()
                .any(|r| !crate::revision_cache::studio_edge(r))
        );
        check(&index.load_studio_revision("HEAD")?, true)?;
        let cached: (i64, Vec<u8>) =
            db.query_row("SELECT rowid,payload FROM code_revision_graph", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        assert!(cached.1.starts_with(b"MCGSEG02"));
        check(&index.load_revision("HEAD")?, false)?;
        assert_eq!(
            db.query_row("SELECT rowid FROM code_revision_graph", [], |r| r
                .get::<_, i64>(0))?,
            cached.0
        );
        let before = checksums()?;
        assert_eq!(before.len(), 3);
        // Invalidation is part of the index transaction, including rollback.
        let tx = db.unchecked_transaction()?;
        tx.execute("UPDATE code_call SET target=NULL WHERE caller IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path='main.py')",[project])?;
        assert!(!checksums()?.contains_key("main.py"));
        tx.rollback()?;
        assert_eq!(checksums()?, before);

        fs::write(
            root.join("main.py"),
            "import os\nfrom helper import work\ndef entry():\n    return work() + work()\n",
        )?;
        let git = |args: &[&str]| -> Result<()> {
            anyhow::ensure!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success(),
                "git failed"
            );
            Ok(())
        };
        git(&["add", "main.py"])?;
        git(&["-c", "commit.gpgsign=false", "commit", "-qm", "edit"])?;
        assert_eq!(index.refresh()?.parsed, 1);
        let dirty = checksums()?;
        assert!(!dirty.contains_key("main.py"));
        assert_eq!(dirty.get("unrelated.py"), before.get("unrelated.py"));
        check(&index.load_studio_revision("HEAD")?, true)?;
        let after = checksums()?;
        assert_eq!(after.len(), 3);
        assert_eq!(after.get("unrelated.py"), before.get("unrelated.py"));
        check(&index.load_studio_revision("HEAD")?, true)?;
        check(&index.load_revision("HEAD")?, false)?;
        // The optional cache is recoverable and never supplies missing sites.
        db.execute_batch("DELETE FROM code_revision_graph; DROP TABLE code_graph_resolved;")?;
        check(&index.load_revision("HEAD")?, false)?;
        assert_eq!(checksums()?.len(), 3);
        Ok(())
    }

    #[test]
    fn derived_test_target_ignores_legacy_call_rowid_order() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("lib.rs"),
            "mod left; mod right;\n#[test] fn test_both() { left::run(); right::run(); }\n",
        )?;
        fs::write(root.join("left.rs"), "pub fn run() {}\n")?;
        fs::write(root.join("right.rs"), "pub fn run() {}\n")?;
        init_repo(&root)?;
        let project = root.to_str().unwrap();
        let db = Connection::open_in_memory()?;
        crate::CodeIndex::new(&db, project).refresh()?;
        let target = || -> Result<String> {
            Ok(db.query_row("SELECT f.path FROM code_rel r JOIN code_symbol t ON t.id=r.target JOIN code_file f ON f.id=t.file WHERE r.kind='TESTS' AND r.receiver='call' AND r.name='run'", [], |row|row.get(0))?)
        };
        let canonical = target()?;
        assert_eq!(canonical, "left.rs");
        // A legacy migration may preserve all parser-owned call fields while
        // changing their SQLite rowids. Same-line competing derived keys must
        // still use the same winner as a clean transient link.
        assert_eq!(db.execute("UPDATE code_call SET rowid=1000000-rowid WHERE caller IN (SELECT id FROM code_symbol WHERE name='test_both') AND name='run'", [])?, 2);
        graph::link(&db, project, &PathDeps::default())?;
        assert_eq!(target()?, canonical);
        let repo = GitRepo::open(project)?;
        let rev = repo.resolve("HEAD")?;
        let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        assert!(
            expected
                .try_certify_existing(&db, &repo, &selected)
                .is_some()
        );
        // Updating just the losing callee must still stage every competing
        // call of the unchanged test, not replace its edge with the loser.
        fs::write(root.join("right.rs"), "pub fn run() { let _ = 1; }\n")?;
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(["-c", "commit.gpgsign=false", "commit", "-qam", "body edit"])
                .status()?
                .success(),
            "commit body edit"
        );
        let report = crate::CodeIndex::new(&db, project).refresh()?;
        assert_eq!(report.parsed, 1);
        assert_eq!(target()?, canonical);
        let rev = repo.resolve("HEAD")?;
        let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        assert!(crate::revision_reuse::can_reuse(
            &db, &repo, &expected, &selected
        )?);
        let actual = RevisionGraph::load_selected(
            &repo,
            &rev,
            Some(&db),
            &selected,
            RevisionDepth::Resolved,
        )?;
        assert_eq!(actual.relations, expected.relations);
        Ok(())
    }

    #[test]
    fn legacy_index_certificate_requires_exact_projection_and_raw_evidence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("lib.rs"),
            "pub fn helper() -> i32 { 1 }\npub fn caller() -> i32 { helper(); helper() }\n",
        )?;
        fs::write(root.join("README.md"), "# Legacy\n")?;
        init_repo(&root)?;
        let db = Connection::open_in_memory()?;
        let project = root.to_str().unwrap();
        crate::CodeIndex::new(&db, project).refresh()?;
        let repo = GitRepo::open(project)?;
        let rev = repo.resolve("HEAD")?;
        let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
        let expected =
            RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
        let certificate = || -> Result<Option<i64>> {
            use rusqlite::OptionalExtension;
            Ok(db
                .query_row(
                    "SELECT trusted FROM code_relation_certificate WHERE project=?",
                    [project],
                    |r| r.get(0),
                )
                .optional()?)
        };
        let load = || -> Result<()> {
            let actual = RevisionGraph::load_selected(
                &repo,
                &rev,
                Some(&db),
                &selected,
                RevisionDepth::Resolved,
            )?;
            assert_eq!(actual.files, expected.files);
            assert_eq!(actual.externals, expected.externals);
            assert_eq!(actual.relations, expected.relations);
            Ok(())
        };

        // A legacy database lacks certificate evidence despite having exactly
        // the same edge and resolver rows as the immutable reference graph.
        crate::revision_reuse::revoke(&db, project)?;
        assert_eq!(certificate()?, None);
        assert!(
            expected
                .try_certify_existing(&db, &repo, &selected)
                .is_some(),
            "auditable legacy index should bypass transient construction"
        );
        assert_eq!(certificate()?, Some(1));
        crate::revision_reuse::revoke(&db, project)?;
        load()?;
        assert_eq!(certificate()?, Some(1));
        load()?;

        // An unobserved receiver inference difference leaves the visible export
        // unchanged but cannot certify a future semantic incremental link.
        crate::revision_reuse::revoke(&db, project)?;
        db.execute("UPDATE code_call SET inference='latent-mismatch'", [])?;
        load()?;
        assert_eq!(certificate()?, Some(0));
        load()?;

        // A stale relation target must not receive even an output-only
        // certificate. The independently linked revision is still returned.
        crate::revision_reuse::revoke(&db, project)?;
        assert!(
            db.execute(
                "UPDATE code_call SET target=NULL WHERE target IS NOT NULL",
                [],
            )? > 0
        );
        load()?;
        assert_eq!(certificate()?, None);
        Ok(())
    }
}

type ParseInput<'a> = (&'a String, &'a String, (String, String));

#[derive(Default)]
struct IndexedParseBatch<'a> {
    tasks: Vec<(ParseInput<'a>, crate::blob::ExactPayload)>,
    keys: HashSet<(String, String)>,
    bytes: usize,
}

impl<'a> IndexedParseBatch<'a> {
    fn push(&mut self, input: ParseInput<'a>, payload: crate::blob::ExactPayload) {
        self.keys.insert(input.2.clone());
        self.bytes += payload.len();
        self.tasks.push((input, payload));
    }

    fn is_full(&self) -> bool {
        // A large individual blob is still allowed, but don't accumulate an
        // entire repository's serialization alongside its graph.
        self.tasks.len() >= 64 || self.bytes >= 32 * 1024 * 1024
    }

    fn flush(
        &mut self,
        parsed: &mut BTreeMap<String, Arc<ParsedUnit>>,
        misses: &mut Vec<ParseInput<'a>>,
        retain: bool,
    ) -> usize {
        if self.tasks.is_empty() {
            return 0;
        }
        let mut clock = crate::IndexTimer::start();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let decode = |(_, payload): &(ParseInput<'a>, crate::blob::ExactPayload)| {
            payload.decode().ok().map(ParsedUnit::from)
        };
        let decoded = if workers == 1 || self.tasks.len() == 1 {
            self.tasks.iter().map(decode).collect::<Vec<_>>()
        } else {
            std::thread::scope(|scope| {
                let chunk = self.tasks.len().div_ceil(workers);
                let joins = self
                    .tasks
                    .chunks(chunk)
                    .map(|group| scope.spawn(move || group.iter().map(decode).collect::<Vec<_>>()))
                    .collect::<Vec<_>>();
                joins
                    .into_iter()
                    .flat_map(|join| join.join().unwrap())
                    .collect::<Vec<_>>()
            })
        };
        clock.record(
            "revision.parse.index_decode",
            "blob_payloads",
            self.tasks.len(),
            self.bytes,
        );
        let mut hits = 0;
        for ((input, _), decoded) in self.tasks.drain(..).zip(decoded) {
            let (path, src, key) = input;
            if let Some(unit) = decoded {
                let unit = Arc::new(unit);
                if retain {
                    remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
                }
                parsed.insert(path.clone(), unit);
                hits += 1;
            } else {
                // A bad indexed payload was an ordinary cache miss before
                // batching. Reparse the actual Git content just as before.
                misses.push((path, src, key));
            }
        }
        self.keys.clear();
        self.bytes = 0;
        hits
    }
}

fn revision_symbol(path: &str, symbol: &crate::parse::Symbol, id: String) -> RevSymbol {
    RevSymbol {
        id,
        path: path.to_owned(),
        name: symbol.name.clone(),
        qualified: symbol.qualified.clone(),
        kind: symbol.kind.clone(),
        start: symbol.start,
        end: symbol.end,
        signature: symbol.signature.clone(),
        body_hash: symbol.body_hash.clone(),
        is_test: symbol.is_test,
        language: identity::language(path).into(),
    }
}

fn parse_many(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
    repository: Option<&[u8; 32]>,
    mode: ExtractMode,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    parse_batch(blobs, db, repository, mode, true)
}

fn parse_batch(
    blobs: &BTreeMap<String, String>,
    db: Option<&Connection>,
    repository: Option<&[u8; 32]>,
    mode: ExtractMode,
    retain: bool,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    if let Some(db) = db {
        revcache::ensure(db)?;
    }
    let mut parsed = BTreeMap::new();
    let mut misses = Vec::new();
    let mut indexed = IndexedParseBatch::default();
    let mut blob_hits = 0;
    let mut timer = crate::IndexTimer::start();
    for (path, src) in blobs {
        if !parse::supports(Path::new(path)) {
            continue;
        }
        let key = cache_key(path, src, mode);
        if indexed.keys.contains(&key) {
            // Same grammar and content: finish the earlier lookup so this
            // path can still use the in-process cache before SQLite.
            blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
        }
        if let Some(hit) = parse_cache()
            .lock()
            .unwrap()
            .entries
            .get(&key)
            .map(|entry| entry.unit.clone())
        {
            parsed.insert(path.clone(), hit);
            continue;
        }
        if let Some(db) = db
            && let Some(cached) = revcache::load(db, &key.0, &key.1)?
        {
            let unit = Arc::new(ParsedUnit::from(cached));
            if retain {
                remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            }
            parsed.insert(path.clone(), unit);
            continue;
        }
        // Worktree parse products can supply Graph facts only for exact Git
        // bytes from the selected tree. Resource definitions may include the
        // repository-relative path and have their own revision cache keys.
        if mode == ExtractMode::Graph
            && !crate::resources::supports(Path::new(path))
            && let (Some(db), Some(repository)) = (db, repository)
            && let Ok(Some(payload)) = crate::blob::load_exact_payload(db, repository, path, src)
        {
            indexed.push((path, src, key), payload);
            if indexed.is_full() {
                blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
            }
            continue;
        }
        misses.push((path, src, key));
    }
    blob_hits += indexed.flush(&mut parsed, &mut misses, retain);
    timer.record(
        "revision.parse.cache_lookup",
        "worktree_blob_hits",
        blob_hits,
        0,
    );
    if !misses.is_empty() {
        // Failed indexed payloads are found after the preceding direct
        // misses. Keep parse and cache insertion in repository path order.
        misses.sort_by(|a, b| a.0.cmp(b.0));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 8);
        let chunk = misses.len().div_ceil(workers).max(1);
        let mut fresh = Vec::new();
        std::thread::scope(|scope| {
            let mut joins = Vec::new();
            for group in misses.chunks(chunk) {
                joins.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    for (path, src, key) in group {
                        local.push(((*path).clone(), key.clone(), parse_one(path, src, mode)?));
                    }
                    Ok::<_, anyhow::Error>(local)
                }));
            }
            for join in joins {
                fresh.extend(join.join().unwrap()?);
            }
            Ok::<_, anyhow::Error>(())
        })?;
        timer.lap("revision.parse", fresh.len());
        if let Some(db) = db {
            let tx = db.unchecked_transaction()?;
            for (_, key, unit) in &fresh {
                revcache::store(&tx, &key.0, &key.1, unit)?;
            }
            revcache::prune(&tx)?;
            tx.commit()?;
            timer.lap("revision.parse_cache_write", fresh.len());
        }
        for (path, key, unit) in fresh {
            let unit = Arc::new(unit);
            if retain {
                remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            }
            parsed.insert(path, unit);
        }
    }
    Ok(parsed)
}

impl RevisionGraph {
    pub fn symbol(&self, id: &str) -> Option<&RevSymbol> {
        self.symbols.iter().find(|s| s.id == id)
    }

    pub fn dependents(&self, id: &str) -> Vec<&RevRelation> {
        self.relations
            .iter()
            .filter(|r| r.to_id == id && r.kind == "CALLS")
            .collect()
    }
}
