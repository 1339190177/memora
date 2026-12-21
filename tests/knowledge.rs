use anyhow::Result;
use memora::knowledge::{NodeKind, ReviewAction, ReviewState};
use memora::{MemoraService, PackRequest, Review};
use std::fs;
use std::process::Command;

fn git(root: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn write_project(root: &std::path::Path) {
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("README.md"),
        "# Payment retry\n\n`Ledger` records a charge.\n\n## Capability: payment retry\n\n`ledger` realizes payment retry through `retry_payment`.\n\n## How it works\n\n1. Accept a retry request\n2. Reuse the original idempotency key\n3. Persist the payment state\n4. 支付重试必须复用原来的幂等键并保持状态可恢复\n\n## Rules\n\n- Retries must not double charge a payment\n- Pending records must not enter default recall\n- `ledger` records charges and retries payments.\n",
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
        "pub fn retry_payment() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn retries_must_not_double_charge() { retry_payment(); }\n}\n",
    )
    .unwrap();
}

#[test]
fn knowledge_build_pack_and_review_round_trip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    write_project(root);
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "init"]);

    let mut service = MemoraService::open(":memory:", root)?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;
    let id = service.propose(
        "local",
        memora::Proposal {
            kind: memora::Kind::Decision,
            content: "Retries reuse the original payment identity".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;

    let report = service.knowledge_build(3)?;
    assert!(report.nodes >= 5, "{report:?}");
    let hits = service.knowledge_query("retry", false, 12, 3)?;
    assert!(hits.iter().any(|n| n.kind == NodeKind::Capability
        || n.kind == NodeKind::Workflow
        || n.kind == NodeKind::Rule));

    let pending = service
        .knowledge()?
        .relations(true, 4)?
        .into_iter()
        .find(|r| r.provenance.review_state == ReviewState::Pending);
    let mut request = PackRequest::new("How does payment retry work?");
    request.mode = Some("flow".into());
    request.budget = Some(8192);
    let pack = service.context_pack(&request, 4)?;
    assert_eq!(pack.schema_version, "memora.context-pack/v1");
    assert!(pack.safety.retrieved_content_is_untrusted);
    assert!(!pack.safety.external_actions_authorized);
    assert!(
        pack.findings
            .iter()
            .all(|f| f.review_state == ReviewState::Approved)
    );
    assert!(
        pack.grounding.design_intent.iter().any(|_| true) || !pack.findings.is_empty(),
        "pack should ground documented intent or findings"
    );
    if let Some(relation) = pending {
        assert!(
            pack.paths
                .iter()
                .flatten()
                .all(|step| step.review_state == ReviewState::Approved)
        );
        service.knowledge_review(&relation.id, ReviewAction::Approve, "local", 5)?;
        let inspected = service.knowledge_inspect(&relation.id, 5)?;
        assert_eq!(
            inspected.relation.unwrap().provenance.review_state,
            ReviewState::Approved
        );
    }

    let symbol = service
        .knowledge()?
        .nodes(false, 4)?
        .into_iter()
        .find(|n| n.kind == NodeKind::CodeSymbol && n.name.contains("retry_payment"));
    if let Some(symbol) = symbol {
        let expanded =
            service.knowledge_expand(&symbol.id, memora::knowledge::QueryMode::Locate, false, 4)?;
        assert!(expanded.nodes.iter().any(|n| n.id == symbol.id));
        assert!(
            pack.code_context
                .iter()
                .any(|hit| hit.name.contains("retry") || hit.knowledge_id.is_some())
                || pack.findings.iter().any(|f| f.kind == "code_symbol")
        );
    }
    Ok(())
}

#[test]
fn pending_candidates_stay_out_of_the_default_pack() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    write_project(tmp.path());
    let service = MemoraService::open(":memory:", tmp.path())?;
    service.knowledge_build(1)?;
    let pending_nodes: Vec<_> = service
        .knowledge()?
        .nodes(true, 1)?
        .into_iter()
        .filter(|n| n.provenance.review_state != ReviewState::Approved)
        .collect();
    let pack = service.context_pack(&PackRequest::new("payment retry rules"), 2)?;
    for node in pending_nodes {
        assert!(pack.findings.iter().all(|f| f.id != node.id));
    }
    let mut hidden = PackRequest::new("payment retry rules");
    hidden.include_domain = false;
    hidden.include_code = false;
    hidden.include_memory = false;
    let empty = service.context_pack(&hidden, 3)?;
    assert!(empty.findings.is_empty());
    assert!(empty.domain_context.is_empty());
    let mut tight = PackRequest::new("支付重试必须复用原来的幂等键");
    tight.budget = Some(1200);
    let bounded = service.context_pack(&tight, 4)?;
    assert!(bounded.budget.used_bytes <= 1200);
    Ok(())
}

#[test]
fn expired_memory_is_not_served_as_verified_after_build() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    write_project(tmp.path());
    let mut service = MemoraService::open(":memory:", tmp.path())?;
    let id = service.propose(
        "local",
        memora::Proposal {
            kind: memora::Kind::Decision,
            content: "Temporary retry window stays current only until expiry".into(),
            topic: None,
            valid_until: Some(10),
            replaces: None,
        },
        1,
    )?;
    service.review(id, Review::Approve, "local", 2)?;
    service.knowledge_build(3)?;
    let live = service.knowledge_query("Temporary retry window", false, 8, 4)?;
    assert!(live.iter().any(|n| {
        n.memory_id == Some(id)
            && n.provenance.review_state == ReviewState::Approved
            && n.provenance.modality == memora::knowledge::Modality::Approved
    }));
    let later = service.knowledge_query("Temporary retry window", false, 8, 11)?;
    assert!(later.iter().all(|n| n.memory_id != Some(id)));
    let pack = service.context_pack(&PackRequest::new("Temporary retry window"), 11)?;
    assert!(pack.findings.iter().all(|f| {
        f.review_state != ReviewState::Approved
            || f.grounding != memora::knowledge::Grounding::VerifiedCurrent
            || !f.statement.contains("Temporary retry window")
    }));
    assert!(pack.grounding.verified_current.iter().all(|finding_id| {
        pack.findings
            .iter()
            .any(|f| &f.id == finding_id && !f.statement.contains("Temporary retry window"))
    }));
    Ok(())
}

#[test]
fn generic_markdown_headings_are_not_approved_capabilities() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    write_project(tmp.path());
    let service = MemoraService::open(":memory:", tmp.path())?;
    service.knowledge_build(1)?;
    let heading = service
        .knowledge()?
        .nodes(true, 1)?
        .into_iter()
        .find(|n| n.name == "Payment retry")
        .expect("generic heading extracted");
    assert_ne!(heading.kind, NodeKind::Capability);
    assert_eq!(heading.provenance.review_state, ReviewState::Pending);
    assert_eq!(
        heading.provenance.modality,
        memora::knowledge::Modality::Intended
    );
    let approved = service.knowledge()?.nodes(false, 1)?;
    assert!(
        approved
            .iter()
            .all(|n| { !(n.kind == NodeKind::Capability && n.name == "Payment retry") })
    );
    Ok(())
}

#[test]
fn capability_realized_by_traverses_to_implementation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    write_project(root);
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "init"]);
    let service = MemoraService::open(":memory:", root)?;
    #[cfg(feature = "code")]
    service.engine().code_index().refresh()?;
    service.knowledge_build(1)?;
    let capability = service
        .knowledge()?
        .nodes(false, 1)?
        .into_iter()
        .find(|n| n.kind == NodeKind::Capability && n.name.contains("payment retry"))
        .expect("evidenced capability");
    let expanded = service.knowledge_expand(
        &capability.id,
        memora::knowledge::QueryMode::Locate,
        false,
        1,
    )?;
    assert!(expanded.relations.iter().any(|r| {
        r.kind == memora::knowledge::RelationKind::RealizedBy && r.from_id == capability.id
    }));
    assert!(
        expanded
            .nodes
            .iter()
            .any(|n| { n.kind == NodeKind::Component || n.kind == NodeKind::CodeSymbol })
    );
    #[cfg(feature = "code")]
    assert!(
        expanded
            .nodes
            .iter()
            .any(|n| n.kind == NodeKind::CodeSymbol && n.name.contains("retry_payment"))
            || expanded
                .paths
                .iter()
                .flatten()
                .any(|step| { step.relation == memora::knowledge::RelationKind::RealizedBy })
    );
    Ok(())
}

#[test]
fn removed_relation_stays_out_after_reapproving_both_endpoints() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    write_project(root);
    let doc = root.join("README.md");
    fs::write(
        &doc,
        "## Capability: payment retry\n\nUse `ledger` and `src`.\n",
    )?;
    let service = MemoraService::open(":memory:", root)?;
    service.knowledge_build(1)?;
    let store = service.knowledge()?;
    let nodes = store.nodes(false, 1)?;
    let capability = &nodes
        .iter()
        .find(|n| n.kind == NodeKind::Capability)
        .unwrap()
        .id;
    let src = &nodes
        .iter()
        .find(|n| n.kind == NodeKind::Component && n.name == "src")
        .unwrap()
        .id;
    let old = store
        .adjacent(capability, true, false, 1)?
        .into_iter()
        .find(|e| &e.to_id == src)
        .unwrap();
    fs::write(&doc, "## Capability: payment retry\n\nUse `ledger`.\n")?;
    service.knowledge_build(2)?;
    service.knowledge_review(capability, ReviewAction::Approve, "owner", 3)?;
    assert!(
        store
            .node_at(src, 3)?
            .unwrap()
            .provenance
            .review_state
            .eligible()
    );
    assert!(store.relation(&old.id)?.is_none());
    assert!(
        store
            .adjacent(capability, true, true, 3)?
            .iter()
            .all(|e| &e.to_id != src)
    );
    assert!(
        service
            .knowledge_review(&old.id, ReviewAction::Revoke, "owner", 4)
            .is_err()
    );
    Ok(())
}

#[test]
fn negative_crate_mention_does_not_declare_a_capability_or_match_root() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::write(root.join("Cargo.toml"), "[package]\nname='memora'\n")?;
    fs::write(
        root.join("README.md"),
        "- `memora-storage` does not own Handoff.\n",
    )?;
    let service = MemoraService::open(":memory:", root)?;
    service.knowledge_build(1)?;
    let store = service.knowledge()?;
    let nodes = store.nodes(true, 1)?;
    let cap = nodes
        .iter()
        .find(|n| n.kind == NodeKind::Capability)
        .unwrap();
    assert_eq!(cap.provenance.review_state, ReviewState::Pending);
    let root_id = &nodes
        .iter()
        .find(|n| n.kind == NodeKind::Component && n.name == "memora")
        .unwrap()
        .id;
    assert!(
        store
            .adjacent(&cap.id, true, true, 1)?
            .iter()
            .all(|e| &e.to_id != root_id)
    );
    Ok(())
}

#[cfg(feature = "code")]
#[test]
fn pack_distinguishes_incoming_outgoing_and_absent_calls() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(
        root.join("lib.rs"),
        "pub fn isolated_probe() {}\npub fn sink_probe() {}\npub fn source_probe() { sink_probe(); }\n",
    )?;
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    let service = MemoraService::open(":memory:", root)?;
    service.engine().code_index().refresh()?;
    service.knowledge_build(1)?;
    for (name, mode, facet, expected) in [
        ("isolated_probe", "impact", "consumers", false),
        ("isolated_probe", "locate", "neighbors", false),
        ("source_probe", "impact", "consumers", false),
        ("source_probe", "locate", "neighbors", true),
        ("sink_probe", "impact", "consumers", true),
    ] {
        let mut request = PackRequest::new(name);
        request.mode = Some(mode.into());
        let pack = service.context_pack(&request, 2)?;
        assert!(pack.drift.is_empty(), "{pack:?}");
        assert!(pack.findings.iter().any(|f| f.name == name));
        assert_eq!(
            pack.coverage.covered.iter().any(|s| s == facet),
            expected,
            "{pack:?}"
        );
        assert_eq!(
            pack.coverage.gaps.iter().any(|g| g.facet == facet),
            !expected
        );
        if name == "sink_probe" {
            let caller = pack.code_context[0].caller.as_ref().unwrap();
            assert_eq!((&*caller.name, caller.call_line), ("source_probe", 3));
        }
    }
    // Older indexes must work without requiring a knowledge rebuild.
    service.knowledge()?.connection().execute(
        "UPDATE knowledge_node SET name=symbol_id WHERE kind='code_symbol'",
        [],
    )?;
    let request = PackRequest::new("isolated_probe");
    let pack = service.context_pack(&request, 3)?;
    assert!(
        !pack.findings.is_empty() && pack.drift.is_empty(),
        "{pack:?}"
    );
    fs::write(
        root.join("lib.rs"),
        "pub fn isolated_probe() { println!(\"changed\"); }\n",
    )?;
    let changed = service.context_pack(&request, 4)?;
    assert!(
        changed.drift.iter().any(|h| h["kind"] == "body_changed"),
        "{changed:?}"
    );
    for hint in &changed.drift {
        assert!(
            !changed
                .grounding
                .verified_current
                .iter()
                .any(|id| hint["id"] == *id)
        );
    }
    Ok(())
}
