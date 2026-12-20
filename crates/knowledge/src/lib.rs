//! Domain IR, provenance-bearing relations, deterministic extraction, and typed graph expansion.
//! Claims stay out of the memory table. Query assembly lives in `memora-context`.

pub mod boundaries;
mod discovery;
pub mod inference;
pub use discovery::{Candidate, Fact, Operation, operations};
mod docs;
mod domain;
mod extract;
mod graph;
mod store;

pub use docs::is_doc_path as docs_path;
pub use domain::*;
pub use extract::build;
pub use graph::{Direction, Expansion, QueryMode, expand, expand_filtered, templates};
pub use store::{KnowledgeStore, ensure_schema};

use anyhow::Result;
use rusqlite::Connection;

pub fn open_store<'a>(db: &'a Connection, project: &'a str) -> Result<KnowledgeStore<'a>> {
    KnowledgeStore::new(db, project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, MemoryStore, Proposal, Review};
    use std::fs;

    fn write_project(root: &std::path::Path) {
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            root.join("README.md"),
            "# Payment retry\n\n`Ledger` records a charge.\n\n## Capability: payment retry\n\n`ledger` realizes payment retry through `retry_payment`.\n\n## How it works\n\n1. Accept a retry request\n2. Reuse the original idempotency key\n3. Persist the payment state\n\n## Rules\n\n- Retries must not double charge a payment\n- Pending records must not enter default recall\n- `ledger` records charges and retries payments.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("docs/adr-0001-idempotency.md"),
            "# ADR 0001: reuse the original payment identity\n\nRetries reuse the original idempotency key so a timeout cannot charge twice.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn retry_payment() {}\n#[cfg(test)]\nmod tests { #[test] fn retries_must_not_double_charge() { assert!(true); } }\n",
        )
        .unwrap();
    }

    #[test]
    fn schema_extracts_real_project_sources_and_keeps_heuristics_pending() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Retries reuse the original payment identity for ledger safety".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 2)?;
        {
            let store = KnowledgeStore::new(memory.connection(), memory.project())?;
            let report = build(&store, 3)?;
            assert!(report.nodes >= 4, "{report:?}");
            let nodes = store.nodes(true, 3)?;
            assert!(
                nodes
                    .iter()
                    .any(|n| n.kind == NodeKind::Component && n.name == "ledger")
            );
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Rule));
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Decision));
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Workflow));
            let pending = store
                .relations(true, 3)?
                .into_iter()
                .filter(|r| r.provenance.review_state == ReviewState::Pending)
                .count();
            let approved_default = store.relations(false, 3)?;
            assert!(
                approved_default
                    .iter()
                    .all(|r| r.provenance.review_state == ReviewState::Approved)
            );
            if pending > 0 {
                let candidate = store
                    .relations(true, 3)?
                    .into_iter()
                    .find(|r| r.provenance.review_state == ReviewState::Pending)
                    .unwrap();
                store.review(&candidate.id, ReviewAction::Approve, "local", 4)?;
                assert_eq!(
                    store
                        .relation(&candidate.id)?
                        .unwrap()
                        .provenance
                        .review_state,
                    ReviewState::Approved
                );
            }
            let hits = store.search("retry", false, 8, 3)?;
            assert!(!hits.is_empty());
        }
        let expired = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Expired retry policy must not stay approved".into(),
                topic: None,
                valid_until: Some(10),
                replaces: None,
            },
            4,
        )?;
        memory.review(expired, Review::Approve, "local", 5)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 11)?;
        let expired_node = store
            .nodes(true, 11)?
            .into_iter()
            .find(|n| n.memory_id == Some(expired))
            .expect("expired decision extracted");
        assert_ne!(expired_node.provenance.review_state, ReviewState::Approved);
        assert!(
            store
                .search("Expired retry policy", false, 8, 11)?
                .iter()
                .all(|n| n.memory_id != Some(expired))
        );
        Ok(())
    }

    #[test]
    fn pending_nodes_cannot_bridge_default_expansion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let pending = store
            .nodes(true, 1)?
            .into_iter()
            .find(|n| n.provenance.review_state == ReviewState::Pending);
        if let Some(node) = pending {
            let expansion = expand(&store, &[node.id], &[], Direction::Both, 2, false, 1)?;
            assert!(expansion.nodes.is_empty());
        }
        Ok(())
    }

    #[test]
    fn generic_headings_stay_pending_design_intent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let heading = store
            .nodes(true, 1)?
            .into_iter()
            .find(|n| n.name == "Payment retry" && n.path.as_deref() == Some("README.md"))
            .expect("generic heading extracted");
        assert_ne!(heading.kind, NodeKind::Capability);
        assert_eq!(heading.provenance.review_state, ReviewState::Pending);
        assert_eq!(heading.provenance.modality, Modality::Intended);
        assert!(
            store
                .nodes(false, 1)?
                .iter()
                .all(|n| !(n.kind == NodeKind::Capability
                    && n.name == "Payment retry"
                    && n.provenance.review_state == ReviewState::Approved))
        );
        Ok(())
    }

    #[test]
    fn memory_that_expires_after_build_is_not_served_as_approved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Temporary retry window stays current only until expiry".into(),
                topic: None,
                valid_until: Some(10),
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 2)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 3)?;
        let live = store
            .search("Temporary retry window", false, 8, 4)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("valid memory served at query time");
        assert_eq!(live.provenance.review_state, ReviewState::Approved);
        assert_eq!(live.provenance.modality, Modality::Approved);
        assert!(
            store
                .search("Temporary retry window", false, 8, 11)?
                .iter()
                .all(|n| n.memory_id != Some(id))
        );
        let expired = store
            .nodes(true, 11)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("expired memory remains inspectable as a candidate");
        assert_ne!(expired.provenance.review_state, ReviewState::Approved);
        assert_ne!(
            expired.provenance.modality.grounding(),
            Grounding::VerifiedCurrent
        );
        Ok(())
    }

    #[test]
    fn capability_realized_by_reaches_implementation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let capability = store
            .nodes(false, 1)?
            .into_iter()
            .find(|n| n.kind == NodeKind::Capability && n.name.contains("payment retry"))
            .expect("evidenced capability extracted");
        let expansion = expand(
            &store,
            std::slice::from_ref(&capability.id),
            &[RelationKind::RealizedBy],
            Direction::Out,
            2,
            false,
            1,
        )?;
        assert!(
            expansion.relations.iter().any(|r| {
                r.kind == RelationKind::RealizedBy
                    && r.from_id == capability.id
                    && r.provenance.review_state == ReviewState::Approved
            }),
            "{expansion:?}"
        );
        assert!(
            expansion
                .nodes
                .iter()
                .any(|n| n.kind == NodeKind::Component || n.kind == NodeKind::CodeSymbol)
        );
        Ok(())
    }
}
