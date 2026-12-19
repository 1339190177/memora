use crate::{
    DomainIrDocument, ReviewStatus, parse_behavior_kind, parse_epistemic, parse_node_kind,
    parse_predicate, parse_state_kind,
};
use anyhow::{Context, Result, ensure};
use memora_storage::{Connection, apply_sql};
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Debug, PartialEq)]
pub struct StoredBehavior {
    pub id: String,
    pub project: String,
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
    pub guards: Vec<String>,
    pub effects: Vec<String>,
    pub implementation: Vec<String>,
    pub verification: Vec<String>,
    pub evidence: Vec<String>,
}

pub struct KnowledgeStore<'a> {
    db: &'a Connection,
    project: &'a str,
}

impl<'a> KnowledgeStore<'a> {
    pub fn ensure_schema(db: &Connection) -> Result<()> {
        apply_sql(db, include_str!("schema.sql"))
    }

    pub fn new(db: &'a Connection, project: &'a str) -> Result<Self> {
        ensure!(!project.trim().is_empty(), "project is required");
        Self::ensure_schema(db)?;
        Ok(Self { db, project })
    }

    pub fn project(&self) -> &str {
        self.project
    }

    /// Persist the reviewed Memory Governance reference slice used by the P0/P1
    /// evaluation. Callers can still supply their own document to replace it.
    pub fn seed_memory_governance(&self, revision: Option<&str>, now: i64) -> Result<()> {
        self.upsert_document(&crate::seed::memory_governance(), revision, now)
    }

    /// Persist only a validated, evidence-bound document. This method is the
    /// boundary between model candidates and durable Domain IR facts.
    pub fn upsert_document(
        &self,
        document: &DomainIrDocument,
        revision: Option<&str>,
        now: i64,
    ) -> Result<()> {
        validate_document(document)?;
        ensure!(
            document.review_status == ReviewStatus::Accepted,
            "only accepted Domain IR can be persisted"
        );
        let tx = self.db.unchecked_transaction()?;
        for evidence in &document.evidence {
            tx.execute(
                "INSERT INTO domain_ir_evidence(project,id,kind,path,line_start,line_end,symbol,revision,digest,excerpt,created_at)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(project,id) DO UPDATE SET kind=excluded.kind,path=excluded.path,
                 line_start=excluded.line_start,line_end=excluded.line_end,symbol=excluded.symbol,
                 revision=excluded.revision,digest=excluded.digest,excerpt=excluded.excerpt",
                params![
                    self.project,
                    evidence.id,
                    evidence.kind,
                    evidence.path,
                    evidence.line_start,
                    evidence.line_end,
                    evidence.symbol,
                    evidence.revision.as_deref().or(revision),
                    evidence.digest,
                    evidence.excerpt,
                    now,
                ],
            )?;
        }
        for node in &document.nodes {
            tx.execute(
                "INSERT INTO domain_ir_node(project,id,kind,label,epistemic,revision,created_at,updated_at)
                 VALUES(?,?,?,?,?,?,?,?)
                 ON CONFLICT(project,id) DO UPDATE SET kind=excluded.kind,label=excluded.label,
                 epistemic=excluded.epistemic,revision=excluded.revision,updated_at=excluded.updated_at",
                params![
                    self.project,
                    node.id,
                    node.kind,
                    node.label,
                    node.epistemic,
                    revision,
                    now,
                    now,
                ],
            )?;
        }
        for claim in &document.claims {
            tx.execute(
                "INSERT INTO domain_ir_claim(project,subject,predicate,object,epistemic,confidence,revision,created_at)
                 VALUES(?,?,?,?,?,?,?,?)
                 ON CONFLICT(project,subject,predicate,object) DO UPDATE SET epistemic=excluded.epistemic,
                 confidence=excluded.confidence,revision=excluded.revision",
                params![
                    self.project,
                    claim.subject,
                    claim.predicate,
                    claim.object,
                    claim.epistemic,
                    claim.confidence,
                    revision,
                    now,
                ],
            )?;
            let id: i64 = tx.query_row(
                "SELECT id FROM domain_ir_claim WHERE project=? AND subject=? AND predicate=? AND object=?",
                params![self.project, claim.subject, claim.predicate, claim.object],
                |row| row.get(0),
            )?;
            tx.execute(
                "DELETE FROM domain_ir_claim_evidence WHERE project=? AND claim_id=?",
                params![self.project, id],
            )?;
            for evidence in &claim.evidence {
                tx.execute(
                    "INSERT INTO domain_ir_claim_evidence(project,claim_id,evidence_id) VALUES(?,?,?)",
                    params![self.project, id, evidence],
                )?;
            }
        }
        for behavior in &document.behaviors {
            tx.execute(
                "INSERT INTO domain_ir_behavior(project,id,kind,operation,subject,from_state,to_state,state_kind,condition,description,epistemic,confidence,revision,created_at,updated_at)
                 VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                 ON CONFLICT(project,id) DO UPDATE SET kind=excluded.kind,operation=excluded.operation,
                 subject=excluded.subject,from_state=excluded.from_state,to_state=excluded.to_state,
                 state_kind=excluded.state_kind,condition=excluded.condition,description=excluded.description,
                 epistemic=excluded.epistemic,confidence=excluded.confidence,revision=excluded.revision,
                 updated_at=excluded.updated_at",
                params![
                    self.project,
                    behavior.id,
                    behavior.kind,
                    behavior.operation,
                    behavior.subject,
                    behavior.from_state,
                    behavior.to_state,
                    behavior.state_kind,
                    behavior.condition,
                    behavior.description,
                    behavior.epistemic,
                    behavior.confidence,
                    revision,
                    now,
                    now,
                ],
            )?;
            tx.execute(
                "DELETE FROM domain_ir_behavior_link WHERE project=? AND behavior_id=?",
                params![self.project, behavior.id],
            )?;
            for (relation, ids) in [
                ("guards", &behavior.guards),
                ("effects", &behavior.effects),
                ("implementation", &behavior.implementation),
                ("verification", &behavior.verification),
            ] {
                for id in ids {
                    tx.execute(
                        "INSERT INTO domain_ir_behavior_link(project,behavior_id,relation,target_id) VALUES(?,?,?,?)",
                        params![self.project, behavior.id, relation, id],
                    )?;
                }
            }
            tx.execute(
                "DELETE FROM domain_ir_behavior_evidence WHERE project=? AND behavior_id=?",
                params![self.project, behavior.id],
            )?;
            for evidence in &behavior.evidence {
                tx.execute(
                    "INSERT INTO domain_ir_behavior_evidence(project,behavior_id,evidence_id) VALUES(?,?,?)",
                    params![self.project, behavior.id, evidence],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_behavior(&self, id: &str) -> Result<Option<StoredBehavior>> {
        let row = self
            .db
            .query_row(
                "SELECT id,project,kind,operation,subject,from_state,to_state,state_kind,condition,
                        description,epistemic,confidence
                 FROM domain_ir_behavior WHERE project=? AND id=?",
                params![self.project, id],
                |row| {
                    Ok(StoredBehavior {
                        id: row.get(0)?,
                        project: row.get(1)?,
                        kind: row.get(2)?,
                        operation: row.get(3)?,
                        subject: row.get(4)?,
                        from_state: row.get(5)?,
                        to_state: row.get(6)?,
                        state_kind: row.get(7)?,
                        condition: row.get(8)?,
                        description: row.get(9)?,
                        epistemic: row.get(10)?,
                        confidence: row.get(11)?,
                        guards: Vec::new(),
                        effects: Vec::new(),
                        implementation: Vec::new(),
                        verification: Vec::new(),
                        evidence: Vec::new(),
                    })
                },
            )
            .optional()?;
        let Some(mut behavior) = row else {
            return Ok(None);
        };
        let mut links = self.db.prepare(
            "SELECT relation,target_id FROM domain_ir_behavior_link WHERE project=? AND behavior_id=? ORDER BY relation,target_id",
        )?;
        for link in links.query_map(params![self.project, id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (relation, target) = link?;
            match relation.as_str() {
                "guards" => behavior.guards.push(target),
                "effects" => behavior.effects.push(target),
                "implementation" => behavior.implementation.push(target),
                "verification" => behavior.verification.push(target),
                _ => {}
            }
        }
        behavior.evidence = self
            .db
            .prepare(
                "SELECT evidence_id FROM domain_ir_behavior_evidence WHERE project=? AND behavior_id=? ORDER BY evidence_id",
            )?
            .query_map(params![self.project, id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(Some(behavior))
    }

    pub fn behavior_for_operation(&self, operation: &str) -> Result<Vec<StoredBehavior>> {
        let ids = self
            .db
            .prepare(
                "SELECT id FROM domain_ir_behavior WHERE project=? AND operation=? ORDER BY id",
            )?
            .query_map(params![self.project, operation], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        ids.into_iter()
            .map(|id| {
                self.get_behavior(&id)
                    .and_then(|value| value.context("behavior disappeared"))
            })
            .collect()
    }
}

fn validate_document(document: &DomainIrDocument) -> Result<()> {
    let ids = document
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    ensure!(ids.len() == document.nodes.len(), "duplicate node id");
    let evidence = document
        .evidence
        .iter()
        .map(|item| item.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    ensure!(
        evidence.len() == document.evidence.len(),
        "duplicate evidence id"
    );
    for item in &document.evidence {
        ensure!(!item.id.trim().is_empty(), "evidence id is empty");
        ensure!(!item.kind.trim().is_empty(), "evidence kind is empty");
        ensure!(!item.path.trim().is_empty(), "evidence path is empty");
        ensure!(!item.path.contains('\0'), "evidence path contains NUL");
        if let (Some(start), Some(end)) = (item.line_start, item.line_end) {
            ensure!(start <= end, "evidence line range is inverted");
        }
    }
    let behavior_ids = document
        .behaviors
        .iter()
        .map(|item| item.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    ensure!(
        behavior_ids.len() == document.behaviors.len(),
        "duplicate behavior id"
    );
    for node in &document.nodes {
        ensure!(
            parse_node_kind(&node.kind).is_some(),
            "unknown node kind {}",
            node.kind
        );
        ensure!(
            parse_epistemic(&node.epistemic).is_some(),
            "unknown epistemic {}",
            node.epistemic
        );
    }
    for claim in &document.claims {
        ensure!(
            ids.contains(claim.subject.as_str()),
            "claim subject missing: {}",
            claim.subject
        );
        ensure!(
            ids.contains(claim.object.as_str()),
            "claim object missing: {}",
            claim.object
        );
        ensure!(
            parse_predicate(&claim.predicate).is_some(),
            "unknown predicate {}",
            claim.predicate
        );
        ensure!(
            parse_epistemic(&claim.epistemic).is_some(),
            "unknown epistemic {}",
            claim.epistemic
        );
        for item in &claim.evidence {
            ensure!(
                evidence.contains(item.as_str()),
                "claim evidence missing: {}",
                item
            );
        }
    }
    for behavior in &document.behaviors {
        ensure!(!behavior.id.trim().is_empty(), "behavior id is empty");
        let kind = parse_behavior_kind(&behavior.kind);
        ensure!(kind.is_some(), "unknown behavior kind {}", behavior.kind);
        ensure!(
            parse_epistemic(&behavior.epistemic).is_some(),
            "unknown epistemic {}",
            behavior.epistemic
        );
        if kind == Some(crate::BehaviorKind::Transition) {
            ensure!(
                behavior.from_state.is_some() && behavior.to_state.is_some(),
                "transition requires from_state and to_state"
            );
        }
        if kind == Some(crate::BehaviorKind::Rule) {
            ensure!(
                behavior
                    .condition
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                    || behavior
                        .description
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty()),
                "rule requires condition or description"
            );
        }
        if let Some(kind) = &behavior.state_kind {
            ensure!(
                parse_state_kind(kind).is_some(),
                "unknown state kind {}",
                kind
            );
        }
        for id in behavior
            .operation
            .iter()
            .chain(&behavior.subject)
            .chain(&behavior.from_state)
            .chain(&behavior.to_state)
            .chain(behavior.guards.iter())
            .chain(behavior.effects.iter())
            .chain(behavior.implementation.iter())
            .chain(behavior.verification.iter())
        {
            ensure!(ids.contains(id.as_str()), "behavior node missing: {}", id);
        }
        for item in &behavior.evidence {
            ensure!(
                evidence.contains(item.as_str()),
                "behavior evidence missing: {}",
                item
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed;
    use memora_storage::open_in_memory;

    #[test]
    fn persists_memory_governance_behavior_with_evidence() -> Result<()> {
        let db = open_in_memory()?;
        let store = KnowledgeStore::new(&db, "memora")?;
        let document = seed::memory_governance();
        store.upsert_document(&document, Some("test-revision"), 10)?;

        let behavior = store
            .get_behavior("behavior.approve.pending_active")?
            .expect("seed behavior");
        assert_eq!(behavior.from_state.as_deref(), Some("state.pending"));
        assert_eq!(behavior.to_state.as_deref(), Some("state.active"));
        assert_eq!(behavior.guards, vec!["rule.current_owner_matches"]);
        assert!(behavior.evidence.contains(&"ev.store.decide".to_string()));
        assert_eq!(store.behavior_for_operation("operation.approve")?.len(), 1);
        Ok(())
    }

    #[test]
    fn refuses_unreviewed_documents() -> Result<()> {
        let db = open_in_memory()?;
        let store = KnowledgeStore::new(&db, "memora")?;
        let card = crate::EvidenceCard {
            project: "memora".into(),
            scope: "test".into(),
            allowed_ids: ["concept.memory".into()].into_iter().collect(),
            evidence_ids: ["ev".into()].into_iter().collect(),
            evidence: vec![crate::EvidenceAnchor {
                id: "ev".into(),
                kind: "source".into(),
                path: "src/lib.rs".into(),
                line_start: None,
                line_end: None,
                symbol: None,
                revision: None,
                digest: None,
                excerpt: None,
            }],
        };
        let candidate = crate::DomainIrCandidate {
            nodes: vec![crate::DomainNodeCandidate {
                id: "concept.memory".into(),
                kind: "concept".into(),
                label: Some("Memory".into()),
                epistemic: "observed".into(),
                evidence: vec!["ev".into()],
            }],
            claims: vec![],
            behaviors: vec![],
        };
        let draft = crate::bind_candidate(&card, &candidate)?;
        assert!(store.upsert_document(&draft, None, 1).is_err());
        Ok(())
    }
}
