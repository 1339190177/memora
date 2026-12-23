//! One-hop Domain IR → implementation/test supplements for an explicit
//! code + knowledge request. Reverse diff traversal lives in review.rs.
use super::{Anchor, Candidate, EvidenceRef, EvidenceSource, digest, review, source_current};
use anyhow::Result;
use memora_code::{CodeIndex, GitRepo};
use memora_knowledge::{KnowledgeStore, Node, NodeKind, Relation, RelationKind};
use serde_json::json;
use std::collections::HashSet;

const SEEDS: usize = 6;
const EDGES_PER_SEED: usize = 4;

#[derive(Default)]
pub(super) struct Forward {
    pub(super) code: Vec<Candidate>,
    pub(super) relations: Vec<Relation>,
    pub(super) nodes: Vec<Node>,
    pub(super) filtered: usize,
    pub(super) support: Vec<(EvidenceRef, Candidate)>,
}

pub(super) fn discover(
    repo: &GitRepo,
    index: &CodeIndex<'_>,
    store: &KnowledgeStore<'_>,
    head: &str,
    nodes: Vec<Node>,
    now: i64,
) -> Result<Forward> {
    let allowed = repo.evidence_paths()?;
    let current = |node: &Node| -> Result<bool> {
        Ok(node.provenance.review_state.eligible()
            && source_current(repo.root(), node, &allowed)
            && review::node_is_committed(repo, node, Some(head))?
            && !memora_storage::sensitive(&node.summary))
    };
    let mut route = Forward::default();
    let mut seen = HashSet::new();
    let mut filtered = HashSet::new();
    for node in nodes.into_iter().take(SEEDS) {
        if !current(&node)? {
            // This seed is independently assessed by the lexical Domain IR
            // provider. Avoid counting it a second time in graph telemetry.
            continue;
        }
        for edge in store
            .adjacent(&node.id, true, false, now)?
            .into_iter()
            .filter(|edge| {
                matches!(
                    edge.kind,
                    RelationKind::RealizedBy
                        | RelationKind::EnforcedBy
                        | RelationKind::AssertedByTest
                )
            })
            .take(EDGES_PER_SEED)
        {
            let Some(target) = store.node_at(&edge.to_id, now)? else {
                continue; // Revoked/deleted endpoints are not eligible coverage.
            };
            if target.kind != NodeKind::CodeSymbol {
                continue;
            }
            let Some((path, id)) = target.path.as_deref().zip(target.symbol_id.as_deref()) else {
                filtered.insert(target.id);
                continue;
            };
            if !current(&target)? {
                filtered.insert(target.id);
                continue;
            }
            if seen.contains(id) {
                if !route.nodes.iter().any(|n| n.id == node.id) {
                    route.nodes.push(node.clone());
                }
                route.relations.push(edge);
                continue;
            }
            let exact = index.def_revision(head, &target.name, Some(path))?;
            let Some(symbol) = exact
                .definitions
                .into_iter()
                .find(|s| s.id == id && s.path == path)
            else {
                filtered.insert(target.id);
                continue;
            };
            let text = review::checked_blob(repo, head, path)?
                .and_then(|blob| review::discovery_text(&blob, symbol.start, symbol.end));
            let Some(text) = text.filter(|text| !text.is_empty() && text.len() <= 4096) else {
                filtered.insert(target.id);
                continue;
            };
            seen.insert(id.to_owned());
            let reference = EvidenceRef {
                provider: EvidenceSource::Code,
                record: path.into(),
                revision: head.into(),
                digest: Some(digest(&text)),
                anchor: Anchor::Lines {
                    start: symbol.start,
                    end: symbol.end,
                },
            };
            route
                .support
                .push((reference.clone(), review::relation_candidate(edge.clone())));
            route.code.push(Candidate {
                reference,
                kind: if symbol.is_test {
                    "domain_linked_test".into()
                } else {
                    "domain_linked_code".into()
                },
                provenance: "git",
                rank: 0,
                excerpt: json!({"text":text,"symbol":id}),
                handle: None,
            });
            if !route.nodes.iter().any(|n| n.id == node.id) {
                route.nodes.push(node.clone());
            }
            route.relations.push(edge);
        }
    }
    route.filtered = filtered.len();
    Ok(route)
}
