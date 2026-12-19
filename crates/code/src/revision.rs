//! In-memory graph for one Git revision. Historical `commit` / `diff` analysis
//! parses blobs at that ref and never mutates the working-tree index.
use crate::{
    git::GitRepo,
    identity::{self, symbol_id},
    parse,
    provenance::{self, Provenance},
};
use anyhow::Result;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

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
}

#[derive(Clone, Debug, Default)]
pub struct RevisionGraph {
    pub rev: String,
    pub files: BTreeMap<String, String>,
    pub symbols: Vec<RevSymbol>,
    pub relations: Vec<RevRelation>,
    pub externals: BTreeSet<String>,
}

impl RevisionGraph {
    pub fn load(repo: &GitRepo, rev: &str) -> Result<Self> {
        let rev = repo.resolve(rev)?;
        let mut graph = Self {
            rev: rev.clone(),
            ..Self::default()
        };
        let mut by_name: HashMap<(String, String), Vec<usize>> = HashMap::new();
        for path in repo.source_files(&rev)? {
            let Some(src) = repo.blob(&rev, &path)? else {
                continue;
            };
            let Some(language) = parse::grammar(Path::new(&path)) else {
                continue;
            };
            let (symbols, imports) = parse::extract(language, &src)?;
            graph.files.insert(path.clone(), src);
            for import in imports {
                graph.externals.insert(import.module.clone());
                graph.relations.push(RevRelation {
                    from_id: format!("file:{path}"),
                    to_id: format!("external:import:{}", import.module),
                    kind: "IMPORTS".into(),
                    line: import.line,
                    resolution: "import".into(),
                    confidence: 1.0,
                    provenance: Provenance::Extracted,
                });
            }
            for symbol in symbols {
                let id = symbol_id(&path, &symbol);
                let index = graph.symbols.len();
                by_name
                    .entry((identity::language(&path).to_owned(), symbol.name.clone()))
                    .or_default()
                    .push(index);
                for call in &symbol.calls {
                    graph.relations.push(RevRelation {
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
                    });
                }
                if let [(route, _)] = symbol.http.endpoints.as_slice() {
                    graph.relations.push(RevRelation {
                        from_id: id.clone(),
                        to_id: format!("external:route:{route}"),
                        kind: "HANDLES_ROUTE".into(),
                        line: symbol.start,
                        resolution: "pattern".into(),
                        confidence: 0.7,
                        provenance: provenance::http_route(),
                    });
                    graph.externals.insert(format!("route:{route}"));
                }
                graph.symbols.push(RevSymbol {
                    id,
                    path: path.clone(),
                    name: symbol.name,
                    qualified: symbol.qualified,
                    kind: symbol.kind,
                    start: symbol.start,
                    end: symbol.end,
                    signature: symbol.signature,
                    body_hash: symbol.body_hash,
                    is_test: symbol.is_test,
                    language: identity::language(&path).into(),
                });
            }
        }
        graph.resolve_calls(&by_name);
        Ok(graph)
    }

    pub(crate) fn resolve_calls(&mut self, by_name: &HashMap<(String, String), Vec<usize>>) {
        let symbols = self.symbols.clone();
        for relation in &mut self.relations {
            if relation.kind != "CALLS" {
                continue;
            }
            let Some(caller) = symbols.iter().find(|s| s.id == relation.from_id) else {
                continue;
            };
            let name = relation
                .to_id
                .rsplit(':')
                .next()
                .unwrap_or_default()
                .to_owned();
            let key = (caller.language.clone(), name.clone());
            let Some(candidates) = by_name.get(&key) else {
                continue;
            };
            let local: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|&i| symbols[i].path == caller.path)
                .collect();
            let pick = if local.len() == 1 {
                Some((local[0], "local_scope", 0.9))
            } else if candidates.len() == 1 {
                Some((candidates[0], "unique_name", 0.35))
            } else {
                None
            };
            if let Some((index, resolution, confidence)) = pick {
                relation.to_id = symbols[index].id.clone();
                relation.resolution = resolution.into();
                relation.confidence = confidence;
                relation.provenance =
                    provenance::from_resolution(Some(resolution), Some(confidence));
            }
        }
    }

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
