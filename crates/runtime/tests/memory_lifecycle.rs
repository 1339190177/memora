use anyhow::Result;
use memora_context::ContextRequest;
use memora_memory::lifecycle::{CRITICAL_AFTER, STALE_AFTER};
use memora_memory::{CodeLocus, Kind, Proposal, Review};
use memora_runtime::MemoraService;
use std::fs;

fn proposal(content: &str) -> Proposal {
    Proposal {
        kind: Kind::Decision,
        content: content.into(),
        topic: None,
        valid_until: None,
        replaces: None,
    }
}

fn approve(service: &mut MemoraService, content: &str, now: i64) -> Result<i64> {
    let id = service.propose("local", proposal(content), now)?;
    service.review(id, Review::Approve, "local", now + 1)?;
    Ok(id)
}

#[test]
fn vitality_and_drift_demote_recall_without_hiding_records() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let fresh = approve(&mut service, "Keep retry bounded for recall ranking", 10)?;
    let stale = approve(
        &mut service,
        "Keep retry bounded for recall ranking too",
        10,
    )?;
    service.bind_locus(
        fresh,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    service.bind_locus(
        stale,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let later = 12 + STALE_AFTER;
    service.record_vitality(fresh, "memory.recall", None, "retry bounded", later - 10)?;
    let trace = service.inspect(&ContextRequest::new("retry bounded", 4096), later)?;
    let fresh_rank = trace
        .candidates
        .iter()
        .position(|item| item.id == fresh)
        .expect("fresh candidate");
    let stale_rank = trace
        .candidates
        .iter()
        .position(|item| item.id == stale)
        .expect("stale candidate");
    assert!(fresh_rank < stale_rank);
    let stale_signal = trace
        .candidates
        .iter()
        .find(|item| item.id == stale)
        .expect("stale signal");
    assert!(stale_signal.signals.demotion > 0);
    assert!(
        stale_signal
            .signals
            .reasons
            .iter()
            .any(|reason| reason.contains("vitality")),
        "{:?}",
        stale_signal.signals.reasons
    );
    let explained = service.explain(stale, later)?;
    let lifecycle = explained.lifecycle.expect("demoted memory explanation");
    assert!(lifecycle.demotion > 0, "{lifecycle:?}");
    assert!(
        lifecycle
            .reasons
            .iter()
            .any(|reason| reason.contains("vitality")),
        "{lifecycle:?}"
    );
    let context = service.recall(&ContextRequest::new("retry bounded", 4096), later)?;
    assert!(context.selected.contains(&fresh), "{context:?}");
    assert!(context.selected.contains(&stale), "{context:?}");
    assert!(
        context
            .demotions
            .iter()
            .any(|item| item.id == stale && item.demotion > 0 && !item.reasons.is_empty()),
        "{context:?}"
    );

    fs::remove_file(dir.path().join("retry.rs"))?;
    let _ = service.lifecycle_status(None, later)?;
    let drifted = service.inspect(&ContextRequest::new("retry bounded", 4096), later)?;
    let drifted_fresh = drifted
        .candidates
        .iter()
        .find(|item| item.id == fresh)
        .expect("fresh after drift");
    assert!(
        drifted_fresh.signals.demotion > stale_signal.signals.demotion
            || drifted_fresh.signals.drift.is_some()
    );
    assert!(
        matches!(drifted_fresh.outcome, memora_context::Outcome::Withheld),
        "stale code-bound memory should be withheld from default packing"
    );
    let isolated = service.recall(&ContextRequest::new("retry bounded", 4096), later)?;
    assert!(
        !isolated.selected.contains(&fresh) && !isolated.selected.contains(&stale),
        "{isolated:?}"
    );
    assert!(
        isolated.withheld.contains(&fresh) && isolated.withheld.contains(&stale),
        "{isolated:?}"
    );
    let explained = service.explain(fresh, later)?;
    let applicability = explained.applicability.expect("audit applicability");
    assert_eq!(
        applicability.applicability,
        memora_memory::Applicability::Stale,
        "{applicability:?}"
    );
    let remaining: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory WHERE id IN (?1, ?2) AND state='active'",
        rusqlite::params![fresh, stale],
        |row| row.get(0),
    )?;
    assert_eq!(remaining, 2);
    Ok(())
}

#[test]
fn sweep_queues_review_idempotently_and_refresh_clears_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep retry grounded in the current file", 10)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    fs::remove_file(dir.path().join("retry.rs"))?;
    let first = service.lifecycle_sweep("local", 20)?;
    assert_eq!(first.queued, 1, "{first:?}");
    assert_eq!(first.reviews.len(), 1, "{first:?}");
    assert_eq!(first.reviews[0].memory_id, id);
    let second = service.lifecycle_sweep("local", 21)?;
    assert_eq!(second.queued, 0, "{second:?}");
    assert_eq!(second.reused, 1, "{second:?}");
    assert_eq!(second.reviews.len(), 1, "{second:?}");
    let state: String =
        service
            .connection()
            .query_row("SELECT state FROM memory WHERE id=?", [id], |row| {
                row.get(0)
            })?;
    assert_eq!(state, "active");

    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    service.record_vitality(id, "memory.recall", None, "retry grounded", 22)?;
    let cleared = service.lifecycle_sweep("local", 23)?;
    assert!(cleared.cleared >= 1, "{cleared:?}");
    assert!(cleared.reviews.is_empty(), "{cleared:?}");
    let status = service.lifecycle_status(Some(id), 23)?;
    assert_eq!(status.memories[0].health, "fresh", "{status:?}");
    Ok(())
}

#[test]
fn lifecycle_status_and_reviews_stay_inside_the_bound_project() -> Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let db = dir_a.path().join("shared.sqlite3");
    let mut service_a = MemoraService::open(&db, dir_a.path())?;
    let mut service_b = MemoraService::open(&db, dir_b.path())?;
    let id_a = approve(&mut service_a, "Keep project A lifecycle isolated", 10)?;
    let id_b = approve(&mut service_b, "Keep project B lifecycle isolated", 10)?;
    let sweep_a = service_a.lifecycle_sweep("local", 12 + CRITICAL_AFTER)?;
    let sweep_b = service_b.lifecycle_sweep("local", 12 + CRITICAL_AFTER)?;
    assert_eq!(sweep_a.reviews.len(), 1, "{sweep_a:?}");
    assert_eq!(sweep_a.reviews[0].memory_id, id_a);
    assert_eq!(sweep_b.reviews.len(), 1, "{sweep_b:?}");
    assert_eq!(sweep_b.reviews[0].memory_id, id_b);
    let status_a = service_a.lifecycle_status(None, 12 + CRITICAL_AFTER)?;
    assert!(status_a.memories.iter().all(|item| item.memory_id == id_a));
    assert!(status_a.reviews.iter().all(|item| item.memory_id == id_a));
    let foreign = service_a.lifecycle_status(Some(id_b), 12 + CRITICAL_AFTER)?;
    assert!(foreign.memories.is_empty(), "{foreign:?}");
    assert!(foreign.reviews.iter().all(|item| item.memory_id == id_a));
    Ok(())
}

#[test]
fn rejected_brief_alternatives_are_not_lifecycle_conflicts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let kept = approve(&mut service, "Keep the accepted brief decision", 10)?;
    let rejected = service.propose("local", proposal("Reject the unused brief alternative"), 12)?;
    service.connection().execute(
        "INSERT INTO brief_item(id,title,rank,peer,reason) VALUES(?1,'kept',1,?2,'pick one')",
        rusqlite::params![kept, rejected],
    )?;
    service.connection().execute(
        "INSERT INTO brief_item(id,title,rank,peer,reason) VALUES(?1,'alt',2,?2,'pick one')",
        rusqlite::params![rejected, kept],
    )?;
    service.review(rejected, Review::Reject, "local", 13)?;
    let status = service.lifecycle_status(Some(kept), 14)?;
    assert_eq!(status.memories[0].health, "fresh", "{status:?}");
    assert!(!status.memories[0].conflict, "{status:?}");
    let sweep = service.lifecycle_sweep("local", 14)?;
    assert!(
        sweep.reviews.iter().all(|item| item.memory_id != kept),
        "{sweep:?}"
    );

    let replacement = service.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Replace the accepted brief decision".into(),
            topic: None,
            valid_until: None,
            replaces: Some(kept),
        },
        15,
    )?;
    service.review(replacement, Review::Approve, "local", 16)?;
    service.connection().execute(
        "UPDATE brief_item SET peer=? WHERE id=?",
        rusqlite::params![kept, replacement],
    )?;
    let after = service.lifecycle_status(Some(replacement), 17)?;
    assert!(!after.memories[0].conflict, "{after:?}");
    Ok(())
}

#[test]
fn review_queue_keeps_one_pending_item_when_reason_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep one lifecycle review item", 10)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    fs::remove_file(dir.path().join("retry.rs"))?;
    let first = service.lifecycle_sweep("local", 20)?;
    assert_eq!(first.reviews.len(), 1, "{first:?}");
    service.connection().execute(
        "INSERT INTO memory_lifecycle_review(
            memory_id,fingerprint,reason,evidence,state,created_at,updated_at)
         VALUES(?1,'lifecycle:dup','old reason','{}','pending',20,20)",
        [id],
    )?;
    let later = 20 + STALE_AFTER;
    let second = service.lifecycle_sweep("local", later)?;
    assert_eq!(second.reviews.len(), 1, "{second:?}");
    assert_eq!(second.reviews[0].memory_id, id);
    Ok(())
}

#[test]
fn reapproval_does_not_clear_unresolved_drift_review() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep drifted reviews after reapproval", 10)?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    fs::remove_file(dir.path().join("retry.rs"))?;
    let queued = service.lifecycle_sweep("local", 20)?;
    assert_eq!(queued.reviews.len(), 1, "{queued:?}");
    service.review(id, Review::Revoke, "local", 21)?;
    service.review(id, Review::Reopen, "local", 22)?;
    service.review(id, Review::Approve, "local", 23)?;
    let pending: i64 = service.connection().query_row(
        "SELECT count(*) FROM memory_lifecycle_review WHERE memory_id=? AND state='pending'",
        [id],
        |row| row.get(0),
    )?;
    assert_eq!(pending, 1);
    let sweep = service.lifecycle_sweep("local", 24)?;
    assert_eq!(sweep.reviews.len(), 1, "{sweep:?}");
    Ok(())
}

#[test]
fn explain_refreshes_lifecycle_after_drift_and_aging() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(
        &mut service,
        "Keep explain current after locus drift and aging",
        10,
    )?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let fresh = service.explain(id, 12)?;
    assert!(
        fresh
            .lifecycle
            .as_ref()
            .is_none_or(|snapshot| snapshot.demotion == 0),
        "{fresh:?}"
    );

    fs::remove_file(dir.path().join("retry.rs"))?;
    let drifted = service.explain(id, 12)?;
    let drifted_lifecycle = drifted.lifecycle.expect("drifted explain");
    assert!(drifted_lifecycle.demotion > 0, "{drifted_lifecycle:?}");
    assert!(
        drifted_lifecycle
            .reasons
            .iter()
            .any(|reason| reason.contains("drift") || reason.contains("missing")),
        "{drifted_lifecycle:?}"
    );

    fs::write(dir.path().join("retry.rs"), "fn retry() {}\n")?;
    service.bind_locus(
        id,
        &CodeLocus {
            path: "retry.rs".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let later = 12 + STALE_AFTER;
    let aged = service.explain(id, later)?;
    let aged_lifecycle = aged.lifecycle.expect("aged explain");
    assert!(aged_lifecycle.demotion > 0, "{aged_lifecycle:?}");
    assert!(
        aged_lifecycle
            .reasons
            .iter()
            .any(|reason| reason.contains("vitality")),
        "{aged_lifecycle:?}"
    );
    Ok(())
}

#[test]
fn unused_confirmed_memory_is_queued_when_critically_stale() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut service = MemoraService::open(":memory:", dir.path())?;
    let id = approve(&mut service, "Keep unused memories reviewable", 10)?;
    let report = service.lifecycle_sweep("local", 12 + CRITICAL_AFTER)?;
    assert_eq!(report.queued, 1, "{report:?}");
    assert_eq!(report.memories[0].health, "critical", "{report:?}");
    let state: String =
        service
            .connection()
            .query_row("SELECT state FROM memory WHERE id=?", [id], |row| {
                row.get(0)
            })?;
    assert_eq!(state, "active");
    Ok(())
}
