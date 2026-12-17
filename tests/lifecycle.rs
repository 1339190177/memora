use anyhow::Result;
use memora::{Center, Kind, Proposal, Review, State};

fn fact(text: &str, replaces: Option<i64>) -> Proposal {
    Proposal {
        kind: Kind::Decision,
        topic: Some("storage.engine".into()),
        content: text.into(),
        valid_until: None,
        replaces,
    }
}

#[test]
fn competing_revisions_and_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Center::open(":memory:", dir.path())?;
    let first = db.propose("one", fact("Database alpha", None), 10)?;
    assert_eq!(db.propose("two", fact("Database alpha", None), 11)?, first);
    assert_eq!(db.explain(first, 11)?.evidence.len(), 2);
    assert!(db.recall("Database", 100, 11)?.selected.is_empty());
    db.review(first, Review::Approve, "owner", 12)?;
    let conflict = db.propose("two", fact("Database beta", None), 13)?;
    assert!(db.review(conflict, Review::Approve, "owner", 13).is_err());
    db.review(conflict, Review::Reject, "owner", 14)?;
    let next = db.propose("one", fact("Database gamma", Some(first)), 15)?;
    let loser = db.propose("two", fact("Database delta", Some(first)), 16)?;
    assert_eq!(db.recall("Database", 100, 16)?.selected, [first]);
    db.review(next, Review::Approve, "owner", 17)?;
    assert!(db.review(loser, Review::Approve, "owner", 18).is_err());
    let old = db.explain(first, 18)?;
    assert_eq!(
        (old.memory.state, old.memory.valid_until),
        (State::Superseded, Some(17))
    );
    assert_eq!(old.successors, [next, loser]);
    assert_eq!(old.audit.last().unwrap().2, "superseded");
    assert_eq!(db.recall("Database", 100, 18)?.selected, [next]);
    db.review(next, Review::Revoke, "owner", 19)?;
    assert!(db.recall("Database", 100, 19)?.selected.is_empty());
    Ok(())
}
#[test]
fn project_boundaries_and_expiry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let path = root.path().join("shared.db");
    let mut db = Center::open(&path, root.path())?;
    let mut p = fact("本地存储使用磁盘", None);
    p.valid_until = Some(25);
    let id = db.propose("one", p, 20)?;
    db.review(id, Review::Approve, "owner", 21)?;
    db.reindex()?;
    let other = Center::open(path, second.path())?;
    assert!(other.explain(id, 22).is_err());
    assert!(other.search(Some("存储"), None, 5, 22)?.is_empty());
    let hit = db.recall("存储", 100, 24)?;
    assert_eq!(hit.selected, [id]);
    assert_eq!(db.recall("存储", hit.bytes - 1, 24)?.over_budget, [id]);
    assert_eq!(db.recall("存储", hit.bytes, 24)?.selected, [id]);
    assert!(db.recall("存储", 100, 25)?.selected.is_empty());
    assert_eq!(db.explain(id, 25)?.memory.state, State::Expired);
    Ok(())
}
