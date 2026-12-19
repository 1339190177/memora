use anyhow::Result;
use memora_handoff::{ContextRequestInput, PrepareRequest, WorkItemInput};
use memora_memory::{Kind, Proposal, Review};
use memora_runtime::MemoraService;
use std::time::Instant;

#[test]
fn handoff_eval_reports_coverage_evidence_and_cost() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(dir.path().join("db.sqlite3"), dir.path())?;
    let id = service.propose(
        "eval",
        Proposal {
            kind: Kind::Constraint,
            content: "Payment retry must reuse the original idempotency identity".into(),
            topic: Some("payment.retry".into()),
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    service.review(id, Review::Approve, "owner", 2)?;
    let started = Instant::now();
    let prepared = service.work_handoff_prepare(
        "claude",
        &PrepareRequest {
            work_item: WorkItemInput {
                title: Some("Eval retry".into()),
                goal: Some("Payment retry idempotency".into()),
                ..Default::default()
            },
            reason: "review".into(),
            context_request: ContextRequestInput {
                query: Some("payment retry idempotency".into()),
                include_memory: true,
                include_domain: true,
                budget_bytes: 8192,
                ..Default::default()
            },
            ..Default::default()
        },
        false,
        3,
    )?;
    let elapsed = started.elapsed();
    let page = service.work_handoff_context(&prepared.handoff_id, Some("all"), None, None, 4)?;
    let text = page.content.to_string();
    let coverage = text.contains("Payment retry") as u8;
    let evidence = text.contains("memory_id") as u8;
    let unsupported = text.contains("hypothesis") as u8;
    assert_eq!(coverage, 1);
    assert_eq!(evidence, 1);
    assert_eq!(unsupported, 0);
    assert!(prepared.context_pack.used_bytes <= 8192);
    assert!(elapsed.as_millis() < 5_000);
    Ok(())
}
