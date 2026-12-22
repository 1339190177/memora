//! Project-local evidence graph. Code and approved domain data stay in their
//! owning SQLite tables. Only versioned Markdown parse products and optional
//! semantic proposals need additional storage. Resolve references *after*
//! loading the entire visible index, including on a Markdown cache hit.
mod analysis;
mod export;
mod load;
mod markdown;
mod resolve;
mod search;
mod semantic;
#[cfg(test)]
mod tests;

use crate::MemoraService;
use anyhow::Result;
use memora_code::Provenance;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

pub use analysis::{Algorithm, CommunityReport};
pub use search::{
    Direction, Filters, PathReport, PathRequest, QueryReport, QueryRequest, Strategy,
};
pub use semantic::{ModelOptions, ModelReport, Proposal};

type Id = usize;

#[derive(Debug, Serialize)]
pub struct Entity {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub source_file: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_kind: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_test: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(skip)]
    text: String,
}

impl Entity {
    fn new(id: String, kind: &str, label: &str, file: &str, line: usize) -> Self {
        Self {
            id,
            kind: kind.into(),
            label: label.into(),
            source_file: file.into(),
            line,
            end_line: None,
            symbol_kind: None,
            is_test: false,
            aliases: vec![],
            text: String::new(),
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.label == name || self.aliases.iter().any(|alias| alias == name)
    }
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub relation: String,
    pub provenance: Provenance,
    pub confidence: f64,
    pub source_file: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    pub resolution: String,
    /// Exact source wording for a semantic relation. Never synthesized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<Box<str>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub conditional: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_state: Option<memora_knowledge::ReviewState>,
}

impl Evidence {
    fn new(relation: &str, file: &str, line: usize, resolution: &str) -> Self {
        Self {
            relation: relation.to_ascii_uppercase(),
            provenance: Provenance::Extracted,
            confidence: 1.0,
            source_file: file.into(),
            line,
            column: None,
            resolution: resolution.into(),
            rationale: None,
            conditional: false,
            review_id: None,
            review_state: None,
        }
    }

    fn scored(mut self, source: Provenance, score: f64) -> Self {
        self.provenance = source;
        self.confidence = score.clamp(0.0, 1.0);
        self
    }
}

struct Edge {
    src: Id,
    dst: Id,
    evidence: Evidence,
}

#[derive(Debug, Serialize)]
pub struct Link<'a> {
    pub source: &'a str,
    pub target: &'a str,
    #[serde(flatten)]
    pub evidence: &'a Evidence,
}

#[derive(Debug, Serialize)]
pub struct Hyperedge {
    pub label: String,
    pub source_file: String,
    pub line: usize,
    pub members: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub source_file: String,
    pub line: usize,
    pub mention: String,
    pub reason: &'static str,
    pub candidates: Vec<String>,
}

#[derive(Default, Debug, Serialize)]
pub struct Coverage {
    pub markdown_parsed: usize,
    pub markdown_reused: usize,
    pub skipped_sensitive: usize,
    pub unresolved_mentions: usize,
    pub ambiguous_mentions: usize,
    pub unresolved_calls: usize,
    pub model_pending: usize,
    pub merged_entities: usize,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
pub struct BuildReport<'a> {
    pub nodes: usize,
    pub edges: usize,
    pub hyperedges: usize,
    pub entity_counts: BTreeMap<&'a str, usize>,
    pub relation_counts: BTreeMap<&'a str, usize>,
    pub coverage: &'a Coverage,
}

#[derive(Default)]
pub struct Graph {
    root: std::path::PathBuf,
    nodes: Vec<Entity>,
    edges: Vec<Edge>,
    ids: HashMap<String, Id>,
    adjacent: Vec<Vec<usize>>,
    hyperedges: Vec<Hyperedge>,
    coverage: Coverage,
    documents: BTreeMap<String, markdown::Document>,
    digests: HashMap<String, String>,
    proposals: Vec<Proposal>,
}

impl Graph {
    /// Resolve selected evidence sites for an explicit, local CLI export.
    pub fn source_lines<'a>(
        &'a self,
        evidence: impl Iterator<Item = &'a Evidence>,
    ) -> Result<BTreeMap<String, BTreeMap<usize, String>>> {
        memora_code::indexed_source_lines(
            &self.root,
            evidence.filter_map(|e| {
                let digest = self.digests.get(&e.source_file)?;
                Some((e.source_file.as_str(), digest.as_str(), e.line))
            }),
        )
    }

    fn insert(&mut self, node: Entity) -> Id {
        if let Some(&i) = self.ids.get(&node.id) {
            return i;
        }
        let id = self.nodes.len();
        self.ids.insert(node.id.clone(), id);
        self.nodes.push(node);
        id
    }

    fn connect(&mut self, src: Id, dst: Id, evidence: Evidence) {
        self.edges.push(Edge { src, dst, evidence });
    }

    fn finish(&mut self) {
        // Keep distinct sites and relation types. Stable order makes equal-cost
        // paths, DFS and community detection independent of SQLite row IDs.
        let evidence_order = |e: &Edge| {
            let rank = match e.evidence.provenance {
                Provenance::Extracted => 0,
                Provenance::Inferred => 1,
                Provenance::Ambiguous => 2,
            };
            (
                rank,
                !matches!(e.evidence.relation.as_str(), "CALLS" | "ASYNC_CALLS"),
            )
        };
        self.edges.sort_by(|a, b| {
            let key = |e: &Edge| {
                (
                    e.src,
                    e.dst,
                    evidence_order(e),
                    e.evidence.line,
                    e.evidence.column,
                )
            };
            key(a)
                .cmp(&key(b))
                .then_with(|| a.evidence.relation.cmp(&b.evidence.relation))
                .then_with(|| a.evidence.source_file.cmp(&b.evidence.source_file))
                .then_with(|| b.evidence.confidence.total_cmp(&a.evidence.confidence))
                .then_with(|| a.evidence.resolution.cmp(&b.evidence.resolution))
                .then_with(|| a.evidence.review_id.cmp(&b.evidence.review_id))
        });
        self.edges.dedup_by(|a, b| {
            a.src == b.src
                && a.dst == b.dst
                && a.evidence.source_file == b.evidence.source_file
                && a.evidence.line == b.evidence.line
                && a.evidence.column == b.evidence.column
                && a.evidence.relation == b.evidence.relation
                && a.evidence.resolution == b.evidence.resolution
                && a.evidence.review_id == b.evidence.review_id
        });
        self.adjacent = vec![vec![]; self.nodes.len()];
        for (i, edge) in self.edges.iter().enumerate() {
            self.adjacent[edge.src].push(i);
            if edge.src != edge.dst {
                self.adjacent[edge.dst].push(i);
            }
        }
    }

    fn link(&self, index: usize) -> Link<'_> {
        let edge = &self.edges[index];
        Link {
            source: &self.nodes[edge.src].id,
            target: &self.nodes[edge.dst].id,
            evidence: &edge.evidence,
        }
    }

    pub fn report(&self) -> BuildReport<'_> {
        let mut entity_counts = BTreeMap::new();
        let mut relation_counts = BTreeMap::new();
        for node in &self.nodes {
            *entity_counts.entry(node.kind.as_str()).or_default() += 1;
        }
        for edge in &self.edges {
            *relation_counts
                .entry(edge.evidence.relation.as_str())
                .or_default() += 1;
        }
        BuildReport {
            nodes: self.nodes.len(),
            edges: self.edges.len(),
            hyperedges: self.hyperedges.len(),
            entity_counts,
            relation_counts,
            coverage: &self.coverage,
        }
    }
}

impl MemoraService {
    /// Refresh Git visibility and code first. Model calls are never implicit.
    pub fn evidence_graph(&self, include_candidates: bool, now: i64) -> Result<Graph> {
        self.engine().code_index().refresh()?;
        let store = self.knowledge()?;
        let db = self.connection();
        let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Deferred)?;
        let mut graph = Graph {
            root: self.project().into(),
            ..Graph::default()
        };
        graph.load_index(&tx, self.project())?;
        let cache = graph.load_documents(&tx, self.project())?;
        graph.resolve_mentions();
        graph.add_knowledge(&store, now)?;
        graph.add_proposals(&tx, self.project(), include_candidates)?;
        tx.commit()?;
        graph.cache_documents(db, self.project(), cache)?;
        graph.finish();
        Ok(graph)
    }
}
