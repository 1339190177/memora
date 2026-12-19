//! Conservative Domain IR candidates produced from Code Graph evidence.
//!
//! Model output is treated as a candidate. It must pass closed-set validation
//! and be bound to source evidence before `KnowledgeStore` persists it.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

pub mod seed;
pub mod store;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Capability,
    Component,
    Concept,
    Operation,
    Workflow,
    Rule,
    State,
    Transition,
    Effect,
    Decision,
    Test,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StateKind {
    Persisted,
    Derived,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorKind {
    Operation,
    Workflow,
    Transition,
    Rule,
    Effect,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    #[default]
    Draft,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Epistemic {
    Observed,
    Declared,
    Intended,
    Hypothesis,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Predicate {
    RealizedBy,
    EnforcedBy,
    TransitionsTo,
    Calls,
    VerifiedBy,
    Uses,
    Constrains,
    Produces,
    Guards,
    HasEffect,
    Implements,
    Verifies,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct EvidenceAnchor {
    pub id: String,
    pub kind: String,
    pub path: String,
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
    pub symbol: Option<String>,
    pub revision: Option<String>,
    pub digest: Option<String>,
    pub excerpt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DomainNodeCandidate {
    pub id: String,
    pub kind: String,
    pub label: Option<String>,
    pub epistemic: String,
    #[serde(default)]
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ClaimCandidate {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub epistemic: String,
    pub confidence: Option<f32>,
    #[serde(default)]
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct BehaviorCandidate {
    pub id: String,
    pub kind: String,
    pub operation: Option<String>,
    pub subject: Option<String>,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub state_kind: Option<String>,
    pub condition: Option<String>,
    pub description: Option<String>,
    pub epistemic: String,
    pub confidence: Option<f32>,
    #[serde(default)]
    pub guards: Vec<String>,
    #[serde(default)]
    pub effects: Vec<String>,
    #[serde(default)]
    pub implementation: Vec<String>,
    #[serde(default)]
    pub verification: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DomainIrCandidate {
    #[serde(default)]
    pub nodes: Vec<DomainNodeCandidate>,
    #[serde(default)]
    pub claims: Vec<ClaimCandidate>,
    #[serde(default)]
    pub behaviors: Vec<BehaviorCandidate>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct DomainIrDocument {
    #[serde(default)]
    pub review_status: ReviewStatus,
    #[serde(default)]
    pub nodes: Vec<DomainNodeCandidate>,
    #[serde(default)]
    pub claims: Vec<ClaimCandidate>,
    #[serde(default)]
    pub behaviors: Vec<BehaviorCandidate>,
    #[serde(default)]
    pub evidence: Vec<EvidenceAnchor>,
}

/// Bind a closed-set model candidate to the evidence card that produced it.
/// The returned document is safe to persist only after this function succeeds.
pub fn bind_candidate(
    card: &EvidenceCard,
    candidate: &DomainIrCandidate,
) -> Result<DomainIrDocument> {
    let report = validate(card, candidate);
    ensure!(
        report.is_valid(),
        "invalid Domain IR candidate: {} errors",
        report.errors.len()
    );
    ensure!(
        !card.evidence.is_empty(),
        "candidate card has no evidence anchors"
    );
    Ok(DomainIrDocument {
        review_status: ReviewStatus::Draft,
        nodes: candidate.nodes.clone(),
        claims: candidate.claims.clone(),
        behaviors: candidate.behaviors.clone(),
        evidence: card.evidence.clone(),
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct EvidenceCard {
    pub project: String,
    pub scope: String,
    #[serde(default)]
    pub allowed_ids: BTreeSet<String>,
    #[serde(default)]
    pub evidence_ids: BTreeSet<String>,
    #[serde(default)]
    pub evidence: Vec<EvidenceAnchor>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct ValidationReport {
    pub valid_nodes: usize,
    pub valid_claims: usize,
    pub invalid_nodes: usize,
    pub invalid_claims: usize,
    pub valid_behaviors: usize,
    pub invalid_behaviors: usize,
    pub errors: Vec<ValidationError>,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Parse a model response after removing an optional Markdown JSON fence.
pub fn parse_candidate(raw: &str) -> Result<DomainIrCandidate> {
    let text = raw.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```JSON"))
        .unwrap_or(text)
        .strip_suffix("```")
        .unwrap_or(text)
        .trim();
    serde_json::from_str(text).context("domain IR candidate is not valid JSON")
}

/// Validate all model-controlled values against the caller-provided card.
/// A model can suggest candidates, but it cannot mint IDs or evidence.
pub fn validate(card: &EvidenceCard, candidate: &DomainIrCandidate) -> ValidationReport {
    let mut report = ValidationReport::default();
    let mut node_ids = HashSet::new();
    let mut claim_keys = HashSet::new();
    let mut behavior_ids = HashSet::new();
    let known_evidence =
        |id: &str| card.evidence_ids.contains(id) || card.evidence.iter().any(|item| item.id == id);

    for (i, node) in candidate.nodes.iter().enumerate() {
        let path = format!("nodes[{i}]");
        let mut valid = true;
        if !card.allowed_ids.contains(&node.id) {
            error(&mut report, &path, format!("unknown node id {:?}", node.id));
            valid = false;
        }
        if parse_node_kind(&node.kind).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown node kind {:?}", node.kind),
            );
            valid = false;
        }
        if parse_epistemic(&node.epistemic).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown epistemic value {:?}", node.epistemic),
            );
            valid = false;
        }
        for evidence in &node.evidence {
            if !known_evidence(evidence) {
                error(
                    &mut report,
                    &path,
                    format!("unknown evidence id {:?}", evidence),
                );
                valid = false;
            }
        }
        if !node_ids.insert(node.id.clone()) {
            error(&mut report, &path, "duplicate node id".into());
            valid = false;
        }
        if valid {
            report.valid_nodes += 1;
        } else {
            report.invalid_nodes += 1;
        }
    }

    for (i, claim) in candidate.claims.iter().enumerate() {
        let path = format!("claims[{i}]");
        let mut valid = true;
        for (name, id) in [("subject", &claim.subject), ("object", &claim.object)] {
            if !card.allowed_ids.contains(id) {
                error(&mut report, &path, format!("unknown {name} id {:?}", id));
                valid = false;
            }
        }
        if parse_predicate(&claim.predicate).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown predicate {:?}", claim.predicate),
            );
            valid = false;
        }
        if parse_epistemic(&claim.epistemic).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown epistemic value {:?}", claim.epistemic),
            );
            valid = false;
        }
        if let Some(confidence) = claim.confidence
            && !(0.0..=1.0).contains(&confidence)
        {
            error(
                &mut report,
                &path,
                "confidence must be between 0 and 1".into(),
            );
            valid = false;
        }
        for evidence in &claim.evidence {
            if !known_evidence(evidence) {
                error(
                    &mut report,
                    &path,
                    format!("unknown evidence id {:?}", evidence),
                );
                valid = false;
            }
        }
        let key = (
            claim.subject.clone(),
            claim.predicate.clone(),
            claim.object.clone(),
        );
        if !claim_keys.insert(key) {
            error(&mut report, &path, "duplicate claim".into());
            valid = false;
        }
        if valid {
            report.valid_claims += 1;
        } else {
            report.invalid_claims += 1;
        }
    }

    let known_ids = &card.allowed_ids;
    for (i, behavior) in candidate.behaviors.iter().enumerate() {
        let path = format!("behaviors[{i}]");
        let mut valid = true;
        if behavior.id.trim().is_empty() {
            error(&mut report, &path, "behavior id is empty".into());
            valid = false;
        }
        if !behavior_ids.insert(behavior.id.clone()) {
            error(&mut report, &path, "duplicate behavior id".into());
            valid = false;
        }
        let behavior_kind = parse_behavior_kind(&behavior.kind);
        if parse_behavior_kind(&behavior.kind).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown behavior kind {:?}", behavior.kind),
            );
            valid = false;
        }
        if behavior_kind == Some(BehaviorKind::Transition)
            && (behavior.from_state.is_none() || behavior.to_state.is_none())
        {
            error(
                &mut report,
                &path,
                "transition requires from_state and to_state".into(),
            );
            valid = false;
        }
        if behavior_kind == Some(BehaviorKind::Rule)
            && behavior
                .condition
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            && behavior
                .description
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
        {
            error(
                &mut report,
                &path,
                "rule requires condition or description".into(),
            );
            valid = false;
        }
        if parse_epistemic(&behavior.epistemic).is_none() {
            error(
                &mut report,
                &path,
                format!("unknown epistemic value {:?}", behavior.epistemic),
            );
            valid = false;
        }
        if let Some(kind) = &behavior.state_kind
            && parse_state_kind(kind).is_none()
        {
            error(&mut report, &path, format!("unknown state kind {:?}", kind));
            valid = false;
        }
        for (name, id) in [
            ("operation", behavior.operation.as_ref()),
            ("subject", behavior.subject.as_ref()),
            ("from_state", behavior.from_state.as_ref()),
            ("to_state", behavior.to_state.as_ref()),
        ] {
            if let Some(id) = id
                && !known_ids.contains(id)
            {
                error(&mut report, &path, format!("unknown {name} id {:?}", id));
                valid = false;
            }
        }
        for (name, ids) in [
            ("guard", &behavior.guards),
            ("effect", &behavior.effects),
            ("implementation", &behavior.implementation),
            ("verification", &behavior.verification),
        ] {
            for id in ids {
                if !known_ids.contains(id) {
                    error(&mut report, &path, format!("unknown {name} id {:?}", id));
                    valid = false;
                }
            }
        }
        if let Some(confidence) = behavior.confidence
            && !(0.0..=1.0).contains(&confidence)
        {
            error(
                &mut report,
                &path,
                "confidence must be between 0 and 1".into(),
            );
            valid = false;
        }
        for evidence in &behavior.evidence {
            if !known_evidence(evidence) {
                error(
                    &mut report,
                    &path,
                    format!("unknown evidence id {:?}", evidence),
                );
                valid = false;
            }
        }
        if valid {
            report.valid_behaviors += 1;
        } else {
            report.invalid_behaviors += 1;
        }
    }

    report
}

fn error(report: &mut ValidationReport, path: &str, message: String) {
    report.errors.push(ValidationError {
        path: path.into(),
        message,
    });
}

pub(crate) fn parse_node_kind(value: &str) -> Option<NodeKind> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase())).ok()
}

pub(crate) fn parse_epistemic(value: &str) -> Option<Epistemic> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase())).ok()
}

pub(crate) fn parse_predicate(value: &str) -> Option<Predicate> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase())).ok()
}

pub(crate) fn parse_state_kind(value: &str) -> Option<StateKind> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase())).ok()
}

pub(crate) fn parse_behavior_kind(value: &str) -> Option<BehaviorKind> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase())).ok()
}

/// Ensure a card itself is usable before sending it to a model.
pub fn validate_card(card: &EvidenceCard) -> Result<()> {
    ensure!(!card.project.trim().is_empty(), "card project is empty");
    ensure!(!card.scope.trim().is_empty(), "card scope is empty");
    ensure!(!card.allowed_ids.is_empty(), "card has no allowed ids");
    ensure!(
        !card.evidence_ids.is_empty() || !card.evidence.is_empty(),
        "card has no evidence ids"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> EvidenceCard {
        EvidenceCard {
            project: "memora".into(),
            scope: "memory-governance".into(),
            allowed_ids: ["memory".into(), "active".into()].into_iter().collect(),
            evidence_ids: ["ev1".into()].into_iter().collect(),
            evidence: Vec::new(),
        }
    }

    #[test]
    fn parses_fenced_json() {
        let candidate = parse_candidate("```json\n{\"nodes\":[],\"claims\":[]}\n```").unwrap();
        assert!(candidate.nodes.is_empty());
    }

    #[test]
    fn rejects_unknown_ids_and_predicates() {
        let candidate = DomainIrCandidate {
            nodes: vec![DomainNodeCandidate {
                id: "missing".into(),
                kind: "Component".into(),
                label: None,
                epistemic: "observed".into(),
                evidence: vec!["ev1".into()],
            }],
            claims: vec![ClaimCandidate {
                subject: "memory".into(),
                predicate: "invented".into(),
                object: "active".into(),
                epistemic: "observed".into(),
                confidence: Some(1.2),
                evidence: vec!["missing".into()],
            }],
            behaviors: Vec::new(),
        };
        let report = validate(&card(), &candidate);
        assert!(!report.is_valid());
        assert_eq!(report.invalid_nodes, 1);
        assert_eq!(report.invalid_claims, 1);
        assert!(report.errors.len() >= 4);
    }

    #[test]
    fn accepts_closed_set_candidate() {
        let candidate = DomainIrCandidate {
            nodes: vec![DomainNodeCandidate {
                id: "memory".into(),
                kind: "Concept".into(),
                label: Some("Memory".into()),
                epistemic: "observed".into(),
                evidence: vec!["ev1".into()],
            }],
            claims: vec![ClaimCandidate {
                subject: "memory".into(),
                predicate: "transitions_to".into(),
                object: "active".into(),
                epistemic: "observed".into(),
                confidence: Some(0.8),
                evidence: vec!["ev1".into()],
            }],
            behaviors: Vec::new(),
        };
        let report = validate(&card(), &candidate);
        assert!(report.is_valid());
        assert_eq!(report.valid_claims, 1);
    }

    #[test]
    fn binds_candidate_to_evidence_anchors() {
        let mut card = card();
        card.evidence.push(EvidenceAnchor {
            id: "ev1".into(),
            kind: "source".into(),
            path: "src/lib.rs".into(),
            line_start: Some(1),
            line_end: Some(2),
            symbol: None,
            revision: Some("abc".into()),
            digest: None,
            excerpt: None,
        });
        let candidate = DomainIrCandidate {
            nodes: vec![],
            claims: vec![],
            behaviors: vec![],
        };
        let document = bind_candidate(&card, &candidate).unwrap();
        assert_eq!(document.review_status, ReviewStatus::Draft);
        assert_eq!(document.evidence[0].path, "src/lib.rs");
    }
}
