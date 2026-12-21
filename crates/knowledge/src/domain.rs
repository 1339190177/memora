use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: &str = "memora.domain-ir/v1";
pub const PACK_SCHEMA: &str = "memora.context-pack/v1";
pub const DEFAULT_BUDGET: usize = 8192;
pub const MAX_BUDGET: usize = 32768;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Capability,
    Concept,
    Workflow,
    Rule,
    Decision,
    Component,
    CodeSymbol,
    Step,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability",
            Self::Concept => "concept",
            Self::Workflow => "workflow",
            Self::Rule => "rule",
            Self::Decision => "decision",
            Self::Component => "component",
            Self::CodeSymbol => "code_symbol",
            Self::Step => "step",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "capability" => Self::Capability,
            "concept" => Self::Concept,
            "workflow" => Self::Workflow,
            "rule" => Self::Rule,
            "decision" => Self::Decision,
            "component" => Self::Component,
            "code_symbol" => Self::CodeSymbol,
            "step" => Self::Step,
            _ => anyhow::bail!("unknown node kind {value}"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    RealizedBy,
    UsesConcept,
    HasStep,
    EnforcedBy,
    AssertedByTest,
    RationaleFor,
}

impl RelationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RealizedBy => "realized_by",
            Self::UsesConcept => "uses_concept",
            Self::HasStep => "has_step",
            Self::EnforcedBy => "enforced_by",
            Self::AssertedByTest => "asserted_by_test",
            Self::RationaleFor => "rationale_for",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "realized_by" => Self::RealizedBy,
            "uses_concept" => Self::UsesConcept,
            "has_step" => Self::HasStep,
            "enforced_by" => Self::EnforcedBy,
            "asserted_by_test" => Self::AssertedByTest,
            "rationale_for" => Self::RationaleFor,
            _ => anyhow::bail!("unknown relation kind {value}"),
        })
    }

    pub fn endpoints(self) -> (NodeKind, &'static [NodeKind]) {
        match self {
            Self::RealizedBy => (
                NodeKind::Capability,
                &[NodeKind::Component, NodeKind::CodeSymbol],
            ),
            Self::UsesConcept => (NodeKind::Capability, &[NodeKind::Concept]),
            Self::HasStep => (NodeKind::Workflow, &[NodeKind::Step]),
            Self::EnforcedBy => (NodeKind::Rule, &[NodeKind::CodeSymbol, NodeKind::Component]),
            Self::AssertedByTest => (NodeKind::Rule, &[NodeKind::CodeSymbol]),
            Self::RationaleFor => (
                NodeKind::Decision,
                &[NodeKind::Rule, NodeKind::Component, NodeKind::Capability],
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    StaticAnalysis,
    ExplicitDeclaration,
    Human,
    Model,
    Memory,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StaticAnalysis => "static_analysis",
            Self::ExplicitDeclaration => "explicit_declaration",
            Self::Human => "human",
            Self::Model => "model",
            Self::Memory => "memory",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "static_analysis" => Self::StaticAnalysis,
            "explicit_declaration" => Self::ExplicitDeclaration,
            "human" => Self::Human,
            "model" => Self::Model,
            "memory" => Self::Memory,
            _ => anyhow::bail!("unknown origin {value}"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    Observed,
    Declared,
    Intended,
    Approved,
    Inferred,
    Hypothesis,
    Unknown,
}

impl Modality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Declared => "declared",
            Self::Intended => "intended",
            Self::Approved => "approved",
            Self::Inferred => "inferred",
            Self::Hypothesis => "hypothesis",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "observed" => Self::Observed,
            "declared" => Self::Declared,
            "intended" => Self::Intended,
            "approved" => Self::Approved,
            "inferred" => Self::Inferred,
            "hypothesis" => Self::Hypothesis,
            "unknown" => Self::Unknown,
            _ => anyhow::bail!("unknown modality {value}"),
        })
    }

    pub fn grounding(self) -> Grounding {
        match self {
            Self::Observed | Self::Approved => Grounding::VerifiedCurrent,
            Self::Declared | Self::Intended => Grounding::DesignIntent,
            Self::Inferred | Self::Hypothesis | Self::Unknown => Grounding::Candidate,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Pending,
    Approved,
    Rejected,
    Revoked,
}

impl ReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "revoked" => Self::Revoked,
            _ => anyhow::bail!("unknown review state {value}"),
        })
    }

    pub fn eligible(self) -> bool {
        matches!(self, Self::Approved)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grounding {
    VerifiedCurrent,
    DesignIntent,
    Candidate,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Approve,
    Reject,
    Revoke,
    Reopen,
}

impl ReviewAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Revoke => "revoke",
            Self::Reopen => "reopen",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "approve" => Self::Approve,
            "reject" => Self::Reject,
            "revoke" => Self::Revoke,
            "reopen" => Self::Reopen,
            _ => anyhow::bail!("unknown review action {value}"),
        })
    }

    pub fn apply(self, current: ReviewState) -> Result<ReviewState> {
        Ok(match (current, self) {
            (ReviewState::Pending, Self::Approve) => ReviewState::Approved,
            (ReviewState::Pending, Self::Reject) => ReviewState::Rejected,
            (ReviewState::Approved, Self::Revoke) => ReviewState::Revoked,
            (ReviewState::Rejected | ReviewState::Revoked, Self::Reopen) => ReviewState::Pending,
            _ => anyhow::bail!("invalid review of {}", current.as_str()),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub evidence: String,
    pub scope: String,
    pub modality: Modality,
    pub confidence: f64,
    pub review_state: ReviewState,
    pub origin: Origin,
}

impl Provenance {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.source.trim().is_empty(), "missing source");
        ensure!(!self.evidence.trim().is_empty(), "missing evidence");
        ensure!(!self.scope.trim().is_empty(), "missing scope");
        ensure!(
            (0.0..=1.0).contains(&self.confidence),
            "confidence must be between 0 and 1"
        );
        ensure!(
            !memora_storage::sensitive(&self.evidence) && !memora_storage::sensitive(&self.source),
            "possible secret"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    pub name: String,
    pub summary: String,
    pub aliases: Vec<String>,
    #[serde(flatten)]
    pub provenance: Provenance,
    pub digest: String,
    pub source_digest: String,
    pub memory_id: Option<i64>,
    pub symbol_id: Option<String>,
    pub path: Option<String>,
    pub updated_at: i64,
}

impl Node {
    pub fn is_code_claim(&self) -> bool {
        self.provenance.source.starts_with("claim:")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Relation {
    pub id: String,
    pub kind: RelationKind,
    pub from_id: String,
    pub to_id: String,
    #[serde(flatten)]
    pub provenance: Provenance,
    pub digest: String,
    pub source_digest: String,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PathStep {
    pub relation: RelationKind,
    pub from_id: String,
    pub to_id: String,
    pub from_name: String,
    pub to_name: String,
    pub modality: Modality,
    pub review_state: ReviewState,
    pub evidence: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Inspection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<serde_json::Value>,
    pub node: Option<Node>,
    pub relation: Option<Relation>,
    pub from: Option<Node>,
    pub to: Option<Node>,
    pub outgoing: Vec<Relation>,
    pub incoming: Vec<Relation>,
    pub reviews: Vec<ReviewEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewEvent {
    pub target_digest: Option<String>,
    pub at: i64,
    pub actor: String,
    pub action: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildReport {
    pub nodes: usize,
    pub relations: usize,
    pub pending: usize,
    pub sources: usize,
    pub skipped_sensitive: usize,
    pub skipped_unreadable: usize,
    pub revision: i64,
}

/// Provenance source for a documentation node. Markdown keeps `doc:path:line`.
pub fn document_source(path: &str, format: &str, anchor: &str) -> String {
    crate::docs::document_source(path, format, anchor)
}

pub fn node_id(project: &str, kind: NodeKind, name: &str) -> String {
    node_id_from(project, kind, name, "")
}

pub fn node_id_from(project: &str, kind: NodeKind, name: &str, source: &str) -> String {
    let digest = blake3::hash(format!("{project}|{}|{name}|{source}", kind.as_str()).as_bytes());
    format!("kn_{}", &digest.to_hex()[..16])
}

pub fn relation_id(
    project: &str,
    kind: RelationKind,
    from_id: &str,
    to_id: &str,
    source: &str,
) -> String {
    let digest =
        blake3::hash(format!("{project}|{}|{from_id}|{to_id}|{source}", kind.as_str()).as_bytes());
    format!("kr_{}", &digest.to_hex()[..16])
}

pub fn content_digest(parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().to_string()
}

pub fn canonical_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}
