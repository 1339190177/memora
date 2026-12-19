use crate::domain::*;
use crate::store::KnowledgeStore;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

const MAX_SEEDS: usize = 12;
const MAX_CANDIDATES: usize = 80;
const MAX_HOPS: usize = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Expansion {
    pub nodes: Vec<Node>,
    pub relations: Vec<Relation>,
    pub paths: Vec<Vec<PathStep>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Out,
    In,
    Both,
}

pub fn expand(
    store: &KnowledgeStore<'_>,
    seeds: &[String],
    kinds: &[RelationKind],
    direction: Direction,
    hops: usize,
    include_ineligible: bool,
    now: i64,
) -> Result<Expansion> {
    expand_filtered(
        store,
        seeds,
        kinds,
        direction,
        hops,
        include_ineligible,
        now,
        |_| true,
    )
}

/// Apply source visibility before traversal, including intermediate nodes.
#[allow(clippy::too_many_arguments)]
pub fn expand_filtered(
    store: &KnowledgeStore<'_>,
    seeds: &[String],
    kinds: &[RelationKind],
    direction: Direction,
    hops: usize,
    include_ineligible: bool,
    now: i64,
    visible: impl Fn(&Node) -> bool,
) -> Result<Expansion> {
    ensure!(hops <= MAX_HOPS, "semantic expansion is limited to 3 hops");
    let hops = hops.max(1);
    let mut seen_nodes = BTreeSet::new();
    let mut seen_rels = BTreeSet::new();
    let mut nodes = Vec::new();
    let mut relations = Vec::new();
    let mut paths = Vec::new();
    let mut queue = VecDeque::new();

    for seed in seeds.iter().take(MAX_SEEDS) {
        if let Some(node) = store.node_at(seed, now)?
            && visible(&node)
            && eligible_node(&node, include_ineligible)
            && seen_nodes.insert(node.id.clone())
        {
            queue.push_back((node.clone(), Vec::new(), 0usize));
            nodes.push(node);
        }
    }

    while let Some((current, path, depth)) = queue.pop_front() {
        if depth >= hops || nodes.len() >= MAX_CANDIDATES {
            continue;
        }
        let mut edges = Vec::new();
        if matches!(direction, Direction::Out | Direction::Both) {
            edges.extend(store.adjacent(&current.id, true, include_ineligible, now)?);
        }
        if matches!(direction, Direction::In | Direction::Both) {
            edges.extend(store.adjacent(&current.id, false, include_ineligible, now)?);
        }
        let mut taken = 0usize;
        for edge in edges {
            if !kinds.is_empty() && !kinds.contains(&edge.kind) {
                continue;
            }
            if !eligible_relation(&edge, include_ineligible) {
                continue;
            }
            let next_id = if edge.from_id == current.id {
                edge.to_id.clone()
            } else {
                edge.from_id.clone()
            };
            let Some(next) = store.node_at(&next_id, now)? else {
                continue;
            };
            // Ineligible nodes cannot act as hidden bridges.
            if !visible(&next) || !eligible_node(&next, include_ineligible) {
                continue;
            }
            if seen_rels.insert(edge.id.clone()) {
                relations.push(edge.clone());
            }
            let mut next_path = path.clone();
            next_path.push(PathStep {
                relation: edge.kind,
                from_id: edge.from_id.clone(),
                to_id: edge.to_id.clone(),
                from_name: store
                    .node_at(&edge.from_id, now)?
                    .map(|n| n.name)
                    .unwrap_or_default(),
                to_name: store
                    .node_at(&edge.to_id, now)?
                    .map(|n| n.name)
                    .unwrap_or_default(),
                modality: edge.provenance.modality,
                review_state: edge.provenance.review_state,
                evidence: edge.provenance.evidence.clone(),
            });
            if seen_nodes.insert(next.id.clone()) {
                nodes.push(next.clone());
                queue.push_back((next, next_path.clone(), depth + 1));
            }
            if !next_path.is_empty() {
                paths.push(next_path);
            }
            taken += 1;
            if taken >= 8 || nodes.len() >= MAX_CANDIDATES {
                break;
            }
        }
    }

    Ok(Expansion {
        nodes,
        relations,
        paths,
    })
}

pub fn templates(mode: QueryMode) -> &'static [RelationKind] {
    match mode {
        QueryMode::Locate => &[RelationKind::RealizedBy, RelationKind::EnforcedBy],
        QueryMode::Explain => &[
            RelationKind::EnforcedBy,
            RelationKind::RationaleFor,
            RelationKind::AssertedByTest,
            RelationKind::UsesConcept,
        ],
        QueryMode::Flow => &[
            RelationKind::HasStep,
            RelationKind::RealizedBy,
            RelationKind::UsesConcept,
            RelationKind::EnforcedBy,
        ],
        QueryMode::Impact => &[
            RelationKind::RealizedBy,
            RelationKind::EnforcedBy,
            RelationKind::AssertedByTest,
            RelationKind::RationaleFor,
        ],
        QueryMode::Overview => &[
            RelationKind::UsesConcept,
            RelationKind::HasStep,
            RelationKind::RealizedBy,
            RelationKind::RationaleFor,
        ],
        QueryMode::Auto => &[
            RelationKind::RealizedBy,
            RelationKind::UsesConcept,
            RelationKind::HasStep,
            RelationKind::EnforcedBy,
            RelationKind::AssertedByTest,
            RelationKind::RationaleFor,
        ],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    Auto,
    Locate,
    Explain,
    Flow,
    Impact,
    Overview,
}

impl QueryMode {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "auto" => Self::Auto,
            "locate" => Self::Locate,
            "explain" => Self::Explain,
            "flow" => Self::Flow,
            "impact" => Self::Impact,
            "overview" => Self::Overview,
            _ => anyhow::bail!("unknown query mode {value}"),
        })
    }

    pub fn detect(query: &str) -> Self {
        let lower = query.to_ascii_lowercase();
        if lower.contains("why")
            || lower.contains("reason")
            || query.contains("为什么")
            || query.contains("理由")
        {
            Self::Explain
        } else if lower.contains("flow")
            || lower.contains("how ")
            || query.contains("如何")
            || query.contains("流程")
            || query.contains("经历")
        {
            Self::Flow
        } else if lower.contains("impact")
            || lower.contains("change")
            || query.contains("修改")
            || query.contains("影响")
        {
            Self::Impact
        } else if lower.contains("overview")
            || lower.contains("organiz")
            || query.contains("全貌")
            || query.contains("组织")
        {
            Self::Overview
        } else if lower.contains("where") || query.contains("在哪") || lower.contains("locate") {
            Self::Locate
        } else {
            Self::Auto
        }
    }

    pub fn required_facets(self) -> &'static [&'static str] {
        match self {
            Self::Locate => &["implementation", "neighbors"],
            Self::Explain => &["rules", "implementation", "rationale"],
            Self::Flow => &["workflow", "implementation", "rules", "verification"],
            Self::Impact => &[
                "implementation",
                "consumers",
                "rules",
                "verification",
                "rationale",
            ],
            Self::Overview => &["capabilities", "workflows", "components", "rules"],
            Self::Auto => &["implementation", "rules", "domain"],
        }
    }
}

fn eligible_node(node: &Node, include_ineligible: bool) -> bool {
    include_ineligible || node.provenance.review_state.eligible()
}

fn eligible_relation(relation: &Relation, include_ineligible: bool) -> bool {
    include_ineligible || relation.provenance.review_state.eligible()
}
