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
    let context = service.recall(&ContextRequest::new("retry bounded", 4096), later)?;
    assert!(context.selected.contains(&fresh), "{context:?}");
    assert!(
        context.selected.first() == Some(&fresh) || context.selected.contains(&stale),
        "{context:?}"
    );
    let trace = service
        .engine()
        .inspect(&ContextRequest::new("retry bounded", 4096), later)?;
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

    fs::remove_file(dir.path().join("retry.rs"))?;
    let _ = service.lifecycle_status(None, later)?;
    let drifted = service
        .engine()
        .inspect(&ContextRequest::new("retry bounded", 4096), later)?;
    let drifted_fresh = drifted
        .candidates
        .iter()
        .find(|item| item.id == fresh)
        .expect("fresh after drift");
    assert!(
        drifted_fresh.signals.demotion > stale_signal.signals.demotion
            || drifted_fresh.signals.drift.is_some()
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
