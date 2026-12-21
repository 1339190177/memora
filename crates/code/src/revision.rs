//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref and never mutates the working-tree index.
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
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const PARSE_CACHE_LIMIT: usize = 2048;

pub(crate) type ParsedUnit = parse::Extracted;

struct ParseCache {
    entries: HashMap<(String, String), Arc<ParsedUnit>>,
    order: VecDeque<(String, String)>,
}

impl From<CachedParse<'_>> for ParsedUnit {
    fn from(value: CachedParse<'_>) -> Self {
        Self {
            symbols: value.symbols.into_owned(),
            imports: value.imports.into_owned(),
            impls: value.impls.into_owned(),
            package: value.package.map(Cow::into_owned),
        }
    }
}

impl<'a> From<&'a ParsedUnit> for CachedParse<'a> {
    fn from(value: &'a ParsedUnit) -> Self {
        Self {
            symbols: Cow::Borrowed(&value.symbols),
            imports: Cow::Borrowed(&value.imports),
            impls: Cow::Borrowed(&value.impls),
            package: value.package.as_deref().map(Cow::Borrowed),
        }
    }
}

fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ParseCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
        })
    })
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

fn remember(cache: &mut ParseCache, key: (String, String), unit: Arc<ParsedUnit>) {
    if !cache.entries.contains_key(&key) {
        cache.order.push_back(key.clone());
    }
    cache.entries.insert(key, unit);
    while cache.entries.len() > PARSE_CACHE_LIMIT {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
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

#[derive(Clone, Debug, Deserialize, Serialize)]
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

#[derive(Clone, Debug, Deserialize, Serialize)]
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

#[derive(Clone, Debug, Default)]
pub struct RevisionGraph {
    pub rev: String,
    pub(crate) tree: String,
    pub(crate) path_selection: PathSelectionSummary,
    pub(crate) unreadable_sources: Vec<String>,
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    pub externals: BTreeSet<String>,
    pub manifests: Vec<(PathBuf, String)>,
    pub(crate) parsed: BTreeMap<String, Arc<ParsedUnit>>,
}

impl RevisionGraph {
    pub(crate) fn load_selected(
        repo: &GitRepo,
        rev: &str,
        db: Option<&Connection>,
        selected: &RevisionPaths,
        depth: RevisionDepth,
    ) -> Result<Self> {
        let mut timer = crate::IndexTimer::start();
        let mut graph = Self {
            rev: rev.to_owned(),
            path_selection: selected.summary,
            ..Self::default()
        };
        let blobs = repo.tree_blobs(rev, &selected.source)?;
        timer.lap("revision.blobs", blobs.len());
        graph.unreadable_sources = selected
            .source
            .iter()
            .filter(|path| !blobs.contains_key(*path))
            .cloned()
            .collect();
        graph.add_blobs(blobs, db, depth.extract_mode())?;
        if !matches!(depth, RevisionDepth::Syntax) {
            graph.manifests = repo
                .tree_blobs(rev, &selected.manifests)?
                .into_iter()
                .map(|(path, text)| (PathBuf::from(path), text))
                .collect();
        }
        timer.lap("revision.graph_inputs", graph.symbols.len());
        match depth {
            RevisionDepth::Resolved => graph.resolve_links()?,
            RevisionDepth::Fast => crate::fast::link(&mut graph),
            RevisionDepth::Syntax => {}
        }
        Ok(graph)
    }

    pub(crate) fn symbols_selected(
        repo: &GitRepo,
        rev: &str,
        db: &Connection,
        paths: &[String],
        depth: RevisionDepth,
    ) -> Result<Vec<RevSymbol>> {
        let blobs = repo.tree_blobs(rev, paths)?;
        let parse = |db| parse_many(&blobs, db, depth.extract_mode());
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
        let units = parse_many(&blobs, None, mode)?;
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
        graph.add_blobs(blobs, db, ExtractMode::Graph)?;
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
            graph.add_blobs(repo.tree_blobs(&rev, &reload)?, db, ExtractMode::Graph)?;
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
        let parsed = parse_many(&blobs, None, ExtractMode::Graph)?;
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
        mode: ExtractMode,
    ) -> Result<()> {
        let parsed = parse_many(&blobs, db, mode)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                self.add_parsed(&path, &src, unit)?;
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
        self.parsed.insert(path.to_owned(), unit.clone());
        self.files.insert(path.to_owned(), digest.to_owned());
        for import in &unit.imports {
            self.externals.insert(import.module.clone());
            self.relations.push(RevRelation {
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
        let ids = assign_ids(path, &unit.symbols);
        for (symbol, id) in unit.symbols.iter().zip(ids) {
            for call in &symbol.calls {
                self.relations.push(RevRelation {
                    from_id: id.clone(),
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
                    self.relations.push(RevRelation {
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
                        self.externals.insert(format!("{external_kind}:{value}"));
                    }
                }
            }
            if let [(route, _)] = symbol.http.endpoints.as_slice() {
                self.relations.push(RevRelation {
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
                self.externals.insert(format!("route:{route}"));
            }
            self.symbols.push(revision_symbol(path, symbol, id));
        }
        Ok(())
    }

    /// Resolve CALLS with the same import / receiver / path linker used by the
    /// working-tree index.
    pub fn resolve_links(&mut self) -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        memora_storage::apply_sql(&db, include_str!("schema.sql"))?;
        let tx = db.transaction()?;
        self.resolve_links_in(&tx)?;
        tx.commit()?;
        Ok(())
    }

    fn resolve_links_in(&mut self, db: &Connection) -> Result<()> {
        let mut timer = crate::IndexTimer::start();
        let project = "revision";
        let mut file_ids = BTreeMap::new();
        for (path, digest) in &self.files {
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, digest])?;
            file_ids.insert(path.clone(), db.last_insert_rowid());
        }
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
        for path in self.files.keys() {
            let Some(unit) = self.parsed.get(path) else {
                continue;
            };
            let file = file_ids[path];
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
                crate::relations::insert_sites(db, id, symbol)?;
            }
        }
        let mut paths = PathDeps::default();
        for (manifest, src) in &self.manifests {
            paths.collect(manifest, src);
        }
        timer.lap("revision.link_inputs", self.symbols.len());
        graph::link(db, project, &paths)?;
        timer.lap("revision.link", self.relations.len());
        let mut derived = db.prepare(
            "SELECT s.stable_id,s.name,t.stable_id,c.receiver,c.resolution,c.confidence,c.kind,c.line
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_symbol t ON t.id=c.target
             WHERE c.kind='SIMILAR_TO' OR (c.kind='DATA_FLOWS' AND c.resolution='return_flow')",
        )?;
        let mut derived_rows = derived.query([])?;
        while let Some(row) = derived_rows.next()? {
            let resolution = row
                .get::<_, Option<String>>(4)?
                .unwrap_or_else(|| "body_hash".into());
            let confidence = row.get::<_, Option<f64>>(5)?.unwrap_or(0.95);
            self.relations.push(RevRelation {
                from_id: row.get(0)?,
                to_id: row.get(2)?,
                kind: row.get(6)?,
                line: row.get::<_, i64>(7)? as usize,
                resolution: resolution.clone(),
                confidence,
                provenance: provenance::from_resolution(Some(&resolution), Some(confidence)),
                call_name: row.get(1)?,
                call_receiver: row.get(3)?,
            });
        }
        apply_linked_targets(db, &mut self.relations)?;
        let mut overrides = db.prepare(
            "SELECT s.stable_id,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_symbol t ON t.id=c.target
             WHERE c.kind='OVERRIDES'",
        )?;
        let mut override_rows = overrides.query([])?;
        while let Some(row) = override_rows.next()? {
            let Some(target) = row.get::<_, Option<String>>(4)? else {
                continue;
            };
            let resolution = row
                .get::<_, Option<String>>(5)?
                .unwrap_or_else(|| "derived".into());
            let confidence = row.get::<_, Option<f64>>(6)?.unwrap_or(0.85);
            self.relations.push(RevRelation {
                from_id: row.get(0)?,
                to_id: target,
                kind: "OVERRIDES".into(),
                line: row.get::<_, i64>(1)? as usize,
                resolution: resolution.clone(),
                confidence,
                provenance: provenance::from_resolution(Some(&resolution), Some(confidence)),
                call_name: row.get(2)?,
                call_receiver: row.get(3)?,
            });
        }
        self.relations.retain(|relation| {
            !relation.to_id.starts_with("unresolved:")
                || relation.kind != "CALLS" && relation.resolution != graph::CONSTRUCTOR_CANDIDATE
        });
        let mut imports = db.prepare(
            "SELECT f.path,i.line,t.path FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target",
        )?;
        let mut rows = imports.query([])?;
        let mut linked = BTreeMap::new();
        while let Some(row) = rows.next()? {
            linked.insert(
                (row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize),
                row.get::<_, Option<String>>(2)?,
            );
        }
        for relation in &mut self.relations {
            if relation.kind != "IMPORTS" {
                continue;
            }
            let path = relation.from_id.trim_start_matches("file:");
            if let Some(Some(target)) = linked.get(&(path.to_owned(), relation.line)) {
                relation.to_id = format!("file:{target}");
                relation.resolution = "import_resolved".into();
                relation.confidence = 1.0;
                relation.provenance = Provenance::Extracted;
            }
        }
        timer.lap("revision.link_results", self.relations.len());
        Ok(())
    }
}

fn apply_linked_targets(db: &Connection, relations: &mut [RevRelation]) -> Result<()> {
    // Keys borrow extraction data. The separate slots let us read SQLite rows
    // without storing copies of their keys or changing relation order.
    let mut keys = HashMap::new();
    let mut updates = Vec::new();
    let mut slots = Vec::new();
    for (index, edge) in relations.iter().enumerate() {
        if !matches!(
            edge.kind.as_str(),
            "CALLS"
                | "USES_TYPE"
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
                | "TESTS"
        ) {
            continue;
        }
        let key = (
            edge.from_id.as_str(),
            edge.kind.as_str(),
            edge.line,
            edge.call_name.as_str(),
            edge.call_receiver.as_str(),
        );
        let slot = *keys.entry(key).or_insert_with(|| {
            updates.push(None);
            updates.len() - 1
        });
        slots.push((index, slot));
    }
    for sql in [
        "SELECT s.stable_id,c.kind,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
         FROM code_rel c
         JOIN code_symbol s ON s.id=c.src
         LEFT JOIN code_symbol t ON t.id=c.target",
        "SELECT s.stable_id,'CALLS',c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
         FROM code_call c
         JOIN code_symbol s ON s.id=c.caller
         LEFT JOIN code_symbol t ON t.id=c.target",
    ] {
        let mut stmt = db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key = (
                row.get_ref(0)?.as_str()?,
                row.get_ref(1)?.as_str()?,
                row.get::<_, i64>(2)? as usize,
                row.get_ref(3)?.as_str()?,
                row.get_ref(4)?.as_str()?,
            );
            if let Some(&slot) = keys.get(&key) {
                // Multiple sites on one line can share a key. As before, the
                // last row wins, including when its target is unresolved.
                updates[slot] = match row.get::<_, Option<String>>(5)? {
                    Some(target) => Some((
                        target,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<f64>>(7)?,
                    )),
                    None => None,
                };
            }
        }
    }
    drop(keys);
    for (edge, slot) in slots {
        if let Some((target, resolution, confidence)) = &updates[slot] {
            let edge = &mut relations[edge];
            edge.to_id.clone_from(target);
            edge.resolution.clear();
            edge.resolution
                .push_str(resolution.as_deref().unwrap_or("resolved"));
            edge.confidence = confidence.unwrap_or(0.0);
            edge.provenance =
                provenance::from_resolution(Some(&edge.resolution), Some(edge.confidence));
        }
    }
    Ok(())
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
    mode: ExtractMode,
) -> Result<BTreeMap<String, Arc<ParsedUnit>>> {
    let mut timer = crate::IndexTimer::start();
    if let Some(db) = db {
        revcache::ensure(db)?;
    }
    let mut parsed = BTreeMap::new();
    let mut misses = Vec::new();
    for (path, src) in blobs {
        if !parse::supports(Path::new(path)) {
            continue;
        }
        let key = cache_key(path, src, mode);
        if let Some(hit) = parse_cache().lock().unwrap().entries.get(&key).cloned() {
            parsed.insert(path.clone(), hit);
            continue;
        }
        if let Some(db) = db
            && let Some(cached) = revcache::load(db, &key.0, &key.1)?
        {
            let unit = Arc::new(ParsedUnit::from(cached));
            remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
            parsed.insert(path.clone(), unit);
            continue;
        }
        misses.push((path, src, key));
    }
    timer.lap("revision.parse_cache_read", parsed.len());
    if !misses.is_empty() {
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
                revcache::store(&tx, &key.0, &key.1, &CachedParse::from(unit))?;
            }
            revcache::prune(&tx)?;
            tx.commit()?;
            timer.lap("revision.parse_cache_write", fresh.len());
        }
        for (path, key, unit) in fresh {
            let unit = Arc::new(unit);
            remember(&mut parse_cache().lock().unwrap(), key, unit.clone());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_results_keep_duplicate_sites_and_their_order() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,stable_id TEXT);
             INSERT INTO code_symbol VALUES (1,'caller'),(2,'first'),(3,'last');
             CREATE TABLE code_rel(src,kind,line,name,receiver,target,resolution,confidence);
             CREATE TABLE code_call(caller,line,name,receiver,target,resolution,confidence);
             INSERT INTO code_call VALUES
                (1,7,'linked','',2,'import',0.9),
                (1,7,'linked','',3,'name',0.7),
                (1,7,'unresolved','',2,'import',0.9),
                (1,7,'unresolved','',NULL,NULL,NULL);",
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
        apply_linked_targets(&db, &mut edges)?;
        assert_eq!(
            edges.each_ref().map(|edge| edge.to_id.as_str()),
            ["last", "unresolved::unresolved", "last"]
        );
        assert_eq!(edges[0].resolution, "name");
        assert_eq!(edges[2].confidence, 0.7);
        assert_eq!(edges[1].provenance, Provenance::Ambiguous);
        Ok(())
    }
}
