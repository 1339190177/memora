//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref and never mutates the working-tree index.
use crate::{
    git::GitRepo,
    graph,
    identity::{self, assign_ids},
    parse,
    provenance::{self, Provenance},
    resolve::PathDeps,
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const PARSE_CACHE_LIMIT: usize = 2048;

#[derive(Clone, Debug)]
pub(crate) struct ParsedUnit {
    symbols: Vec<parse::Symbol>,
    imports: Vec<crate::imports::Import>,
    impls: Vec<parse::TraitImpl>,
}

struct ParseCache {
    entries: HashMap<(String, String), Arc<ParsedUnit>>,
    order: VecDeque<(String, String)>,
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
    match Path::new(path).extension().and_then(|ext| ext.to_str()) {
        Some("tsx") => "tsx".into(),
        Some("ts" | "mts" | "cts") => "ts".into(),
        Some(ext) => ext.into(),
        None => "unknown".into(),
    }
}

fn parse_cached(path: &str, src: &str) -> Result<Arc<ParsedUnit>> {
    let digest = blake3::hash(src.as_bytes()).to_hex().to_string();
    let key = (cache_grammar(path), digest);
    {
        let mut cache = parse_cache().lock().unwrap();
        if let Some(hit) = cache.entries.get(&key).cloned() {
            cache.order.retain(|item| item != &key);
            cache.order.push_back(key);
            return Ok(hit);
        }
    }
    let (symbols, imports, impls) = parse::extract_path(Path::new(path), src)?;
    let unit = Arc::new(ParsedUnit {
        symbols,
        imports,
        impls,
    });
    let mut cache = parse_cache().lock().unwrap();
    if !cache.entries.contains_key(&key) {
        cache.order.push_back(key.clone());
    }
    cache.entries.insert(key, unit.clone());
    while cache.entries.len() > PARSE_CACHE_LIMIT {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
    Ok(unit)
}

#[derive(Clone, Debug, Serialize)]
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

#[derive(Clone, Debug, Serialize)]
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
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    pub externals: BTreeSet<String>,
    pub manifests: Vec<(PathBuf, String)>,
    pub(crate) parsed: BTreeMap<String, Arc<ParsedUnit>>,
}

impl RevisionGraph {
    pub fn load(repo: &GitRepo, rev: &str) -> Result<Self> {
        let mut graph = Self::load_unresolved(repo, rev)?;
        graph.resolve_links()?;
        Ok(graph)
    }

    pub fn load_unresolved(repo: &GitRepo, rev: &str) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            manifests: repo.manifests(&rev)?,
            ..Self::default()
        };
        let paths = repo.source_files(&rev)?;
        let blobs = repo.blobs(&rev, &paths)?;
        let parsed = parse_many(&blobs)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                graph.add_parsed(&path, &src, unit)?;
            }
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
        let parsed = parse_many(&blobs)?;
        for (path, src) in blobs {
            if let Some(unit) = parsed.get(&path) {
                graph.add_parsed(&path, &src, unit)?;
            }
        }
        graph.resolve_links()?;
        Ok(graph)
    }

    fn add_parsed(&mut self, path: &str, src: &str, unit: &ParsedUnit) -> Result<()> {
        let symbols = unit.symbols.clone();
        let imports = unit.imports.clone();
        self.parsed.insert(path.to_owned(), Arc::new(unit.clone()));
        self.files.insert(path.to_owned(), src.to_owned());
        for import in imports {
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
        let ids = assign_ids(path, &symbols);
        for (symbol, id) in symbols.into_iter().zip(ids) {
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
            for (kind, sites) in [
                ("USES_TYPE", &symbol.types),
                ("IMPLEMENTS", &symbol.implements),
                ("READS_FIELD", &symbol.fields),
                ("TESTS", &symbol.tests),
            ] {
                for site in sites {
                    self.relations.push(RevRelation {
                        from_id: id.clone(),
                        to_id: format!("unresolved:{}", site.name),
                        kind: kind.into(),
                        line: site.line,
                        resolution: "unresolved".into(),
                        confidence: 0.0,
                        provenance: Provenance::Ambiguous,
                        call_name: site.name.clone(),
                        call_receiver: site.receiver.clone(),
                    });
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
            self.symbols.push(RevSymbol {
                id,
                path: path.to_owned(),
                name: symbol.name,
                qualified: symbol.qualified,
                kind: symbol.kind,
                start: symbol.start,
                end: symbol.end,
                signature: symbol.signature,
                body_hash: symbol.body_hash,
                is_test: symbol.is_test,
                language: identity::language(path).into(),
            });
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
        let project = "revision";
        let mut file_ids = BTreeMap::new();
        for (path, src) in &self.files {
            db.prepare_cached("INSERT INTO code_file(project,path,digest) VALUES(?,?,?)")?
                .execute(params![project, path, src.len().to_string()])?;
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
            file_ids.insert(path.to_owned(), db.last_insert_rowid());
        }
        let mut symbol_ids = BTreeMap::new();
        for path in self.files.keys() {
            let Some(unit) = self.parsed.get(path) else {
                continue;
            };
            let symbols = unit.symbols.clone();
            let imports = unit.imports.clone();
            let impls = unit.impls.clone();
            let file = file_ids[path];
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS code_impl(
                    file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
                    trait_name TEXT NOT NULL, type_name TEXT NOT NULL, line INTEGER NOT NULL,
                    PRIMARY KEY(file,trait_name,type_name,line));",
            )?;
            for item in impls {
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
            for binding in imports {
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
            let ids = assign_ids(path, &symbols);
            for (symbol, stable) in symbols.into_iter().zip(ids) {
                db.prepare_cached(
                    "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,stable_id,signature,body_hash)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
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
                        symbol.body_hash
                    ],
                )?;
                let id = db.last_insert_rowid();
                symbol_ids.insert(stable, id);
                for site in symbol.calls {
                    db.prepare_cached(
                        "INSERT INTO code_call(caller,name,receiver,line,col,inference,inferred_type) VALUES(?,?,?,?,?,?,?)
                         ON CONFLICT(caller,name,receiver,line,col) DO NOTHING",
                    )?
                    .execute(params![
                        id,
                        site.name,
                        site.receiver,
                        site.line as i64,
                        site.col as i64,
                        site.inference,
                        site.inferred_type
                    ])?;
                }
                for (kind, sites) in [
                    ("USES_TYPE", &symbol.types),
                    ("IMPLEMENTS", &symbol.implements),
                    ("READS_FIELD", &symbol.fields),
                    ("TESTS", &symbol.tests),
                ] {
                    for site in sites {
                        db.prepare_cached(
                            "INSERT INTO code_rel(src,kind,name,receiver,line) VALUES(?,?,?,?,?)
                             ON CONFLICT(src,kind,name,receiver,line) DO NOTHING",
                        )?
                        .execute(params![
                            id,
                            kind,
                            site.name,
                            site.receiver,
                            site.line as i64
                        ])?;
                    }
                }
            }
        }
        let mut paths = PathDeps::default();
        for (manifest, src) in &self.manifests {
            paths.collect(manifest, src);
        }
        graph::link(db, project, &paths)?;
        crate::relations::link(db, project)?;
        let mut resolved_rel = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT s.stable_id,c.kind,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             LEFT JOIN code_symbol t ON t.id=c.target",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            resolved_rel.insert(
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? as usize,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ),
                (
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<f64>>(7)?,
                ),
            );
        }
        for relation in &mut self.relations {
            if !matches!(
                relation.kind.as_str(),
                "USES_TYPE" | "IMPLEMENTS" | "READS_FIELD" | "TESTS"
            ) {
                continue;
            }
            let Some((target, resolution, confidence)) = resolved_rel.get(&(
                relation.from_id.clone(),
                relation.kind.clone(),
                relation.line,
                relation.call_name.clone(),
                relation.call_receiver.clone(),
            )) else {
                continue;
            };
            if let Some(target) = target {
                relation.to_id = target.clone();
                relation.resolution = resolution.clone().unwrap_or_else(|| "resolved".into());
                relation.confidence = confidence.unwrap_or(0.0);
                relation.provenance = provenance::from_resolution(
                    Some(relation.resolution.as_str()),
                    Some(relation.confidence),
                );
            }
        }
        let mut resolved = BTreeMap::new();
        let mut stmt = db.prepare(
            "SELECT s.stable_id,c.line,c.name,c.receiver,t.stable_id,c.resolution,c.confidence
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             LEFT JOIN code_symbol t ON t.id=c.target",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            resolved.insert(
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ),
                (
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<f64>>(6)?,
                ),
            );
        }
        for relation in &mut self.relations {
            if relation.kind != "CALLS" {
                continue;
            }
            let Some((target, resolution, confidence)) = resolved.get(&(
                relation.from_id.clone(),
                relation.line,
                relation.call_name.clone(),
                relation.call_receiver.clone(),
            )) else {
                continue;
            };
            if let Some(target) = target {
                relation.to_id = target.clone();
                relation.resolution = resolution.clone().unwrap_or_else(|| "resolved".into());
                relation.confidence = confidence.unwrap_or(0.0);
                relation.provenance = provenance::from_resolution(
                    Some(relation.resolution.as_str()),
                    Some(relation.confidence),
                );
            }
        }
        self.relations.retain(|relation| {
            relation.kind != "CALLS" || !relation.to_id.starts_with("unresolved:")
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
        Ok(())
    }
}

fn parse_many(blobs: &BTreeMap<String, String>) -> Result<BTreeMap<String, ParsedUnit>> {
    let items: Vec<_> = blobs.iter().collect();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 8);
    let chunk = items.len().div_ceil(workers).max(1);
    let mut parsed = BTreeMap::new();
    std::thread::scope(|scope| {
        let mut joins = Vec::new();
        for group in items.chunks(chunk) {
            joins.push(scope.spawn(move || {
                let mut local = Vec::new();
                for (path, src) in group {
                    if parse::grammar(Path::new(path)).is_none() {
                        continue;
                    }
                    local.push(((*path).clone(), parse_cached(path, src)?));
                }
                Ok::<_, anyhow::Error>(local)
            }));
        }
        for join in joins {
            for (path, unit) in join.join().unwrap()? {
                parsed.insert(path, (*unit).clone());
            }
        }
        Ok::<_, anyhow::Error>(())
    })?;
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
