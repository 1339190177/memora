use anyhow::Result;
use memora::{Center, ContextRequest, Review, session::SessionQuery};
use serde_json::json;
use std::fs;

#[test]
fn task_anchors_are_exact_and_trial_cannot_change_the_real_context() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let project = tmp.path();
    fs::write(
        project.join("AGENTS.md"),
        "src/mcp.rs validates Recall before use\nsrc/web.rs validates RecallPreview\nsrc/mcp.rs pending suggestion\n",
    )?;
    let mut center = Center::open(":memory:", project)?;
    center.scan(project, false, 1)?;
    let id = |q: &str| center.search(Some(q), None, 1, 1).unwrap()[0].id;
    let first = id("before");
    let second = id("RecallPreview");
    let pending = id("suggestion");
    for key in [first, second] {
        center.review(key, Review::Approve, "test", 2)?;
    }
    assert!(
        center
            .recall("修改逻辑 src/other.rs", 4096, 3)?
            .selected
            .is_empty()
    );
    let mut q = ContextRequest::new("修改逻辑", 4096);
    q.files = vec!["src/other.rs".into()];
    assert!(center.context(&q, 3)?.selected.is_empty());
    q.symbols = vec!["Recall".into()];
    assert_eq!(center.context(&q, 3)?.selected, [first]);
    q.symbols.clear();
    q.files = vec!["src/mcp.rs".into()];
    let lab = center.engine().simulate(&q, &[pending], 3)?;
    assert_eq!(lab.actual.context.selected, [first]);
    assert_eq!(lab.actual.candidates.len(), 1);
    assert!(lab.actual.candidates[0].signals.file);
    assert!(lab.preview.selected.contains(&pending));
    assert_eq!(center.context(&q, 3)?.text, lab.actual.context.text);
    q.task = "validates".into();
    q.limit = Some(1);
    let trace = center.engine().inspect(&q, 3)?;
    assert_eq!(trace.context.selected, [first]);
    assert!(trace.candidates[0].signals.lexical_rank.is_some());
    q.budget = 1;
    assert_eq!(center.context(&q, 3)?.over_budget.len(), 2);
    center.review(first, Review::Revoke, "test", 4)?;
    assert_eq!(center.context(&q, 4)?.over_budget, [second]);
    Ok(())
}

#[test]
fn session_occurrences_are_ordered_scoped_and_withdrawable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let dir = home.join(".codex/sessions");
    fs::create_dir_all(&dir)?;
    let other = home.join("other");
    fs::create_dir(&other)?;
    let mut center = Center::open(home.join("db"), &home)?;
    let mut sibling = Center::open(home.join("db"), &other)?;
    let header = json!({"type":"session_meta","payload":{"cwd":home}});
    let switch = json!({"type":"turn_context","payload":{"cwd":other}});
    let msg = |role: &str, text: &str| json!({"type":"response_item","payload":{"role":role,"type":"message","content":text}});
    let mut log = format!("{header}\n");
    for (i, text) in [
        "first",
        "需要审批",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "保留人工审批",
        "final",
    ]
    .iter()
    .enumerate()
    {
        log.push_str(&format!(
            "{}\n",
            msg(if i % 2 == 0 { "assistant" } else { "user" }, text)
        ));
    }
    log.push_str(&format!("{switch}\n{}\n", msg("user", "foreign-only")));
    fs::write(dir.join("one.jsonl"), &log)?;
    fs::write(
        dir.join("two.jsonl"),
        format!(
            "{header}\n{}\n{}\n",
            msg("user", "需要审批"),
            msg("assistant", "different")
        ),
    )?;
    fs::write(home.join("AGENTS.md"), "需要审批")?;
    center.scan(&home, false, 1)?;
    sibling.scan(&home, false, 1)?;
    let q = SessionQuery::new("需要审批");
    let page = center.engine().search_sessions(&q, 2)?;
    assert_eq!(page.total, 2);
    let mut paged = SessionQuery::new("需要审批");
    paged.limit = 1;
    paged.offset = 1;
    assert_eq!(
        center.engine().search_sessions(&paged, 2)?.items[0].occurrence,
        page.items[1].occurrence
    );
    paged.offset = 2;
    let empty = center.engine().search_sessions(&paged, 2)?;
    assert_eq!(empty.total, 2);
    assert!(empty.items.is_empty());
    paged.offset = 0;
    paged.agent = Some("claude");
    assert_eq!(center.engine().search_sessions(&paged, 2)?.total, 0);
    assert_eq!(page.items[0].id, page.items[1].id);
    assert_ne!(page.items[0].occurrence, page.items[1].occurrence);
    let key = page
        .items
        .iter()
        .find(|m| m.session == "one.jsonl")
        .unwrap()
        .occurrence;
    let w = center.engine().session_window(key, 1, 1)?;
    assert_eq!((w.total, w.matched), (9, 1));
    assert_eq!(
        w.messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["first", "需要审批", "third"]
    );
    assert_eq!(w.closing[0].content, "保留人工审批");
    assert_eq!(w.closing[1].content, "final");
    let last = center
        .engine()
        .session_window(w.closing[1].occurrence, 0, 0)?;
    assert_eq!(last.messages.len(), 1);
    assert!(last.closing.is_empty());
    assert!(sibling.engine().session_window(key, 4, 4).is_err());
    assert!(center.engine().session_window(key, usize::MAX, 4).is_err());
    assert!(center.recall("审批", 4096, 2)?.selected.is_empty());
    assert_eq!(
        center
            .engine()
            .search_sessions(&SessionQuery::new(""), 2)?
            .total,
        11
    );
    fs::remove_file(dir.join("one.jsonl"))?;
    center.scan(&home, false, 3)?;
    assert!(center.engine().session_window(key, 1, 1).is_err());
    assert_eq!(center.engine().search_sessions(&q, 3)?.total, 1);
    Ok(())
}

#[test]
fn opencode_shared_database_keeps_conversations_separate() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let path = home.join(".local/share/opencode/opencode.db");
    fs::create_dir_all(path.parent().unwrap())?;
    let db = rusqlite::Connection::open(path)?;
    db.execute_batch("CREATE TABLE session(id,directory);CREATE TABLE message(id,session_id,data);CREATE TABLE part(id,message_id,session_id,time_created,data);")?;
    for id in ["s", "s2"] {
        db.execute(
            "INSERT INTO session VALUES (?1,?2)",
            rusqlite::params![id, home.to_str()],
        )?;
        db.execute(
            "INSERT INTO message VALUES (?1,?1,?2)",
            [id, r#"{"role":"user"}"#],
        )?;
    }
    for (part, id, time, content) in [
        ("a", "s", 20, "last"),
        ("b", "s2", 15, "unrelated"),
        ("z", "s", 10, "first"),
    ] {
        db.execute(
            "INSERT INTO part VALUES (?1,?2,?2,?3,?4)",
            rusqlite::params![
                part,
                id,
                time,
                json!({"type":"text","text":content}).to_string()
            ],
        )?;
    }
    let mut center = Center::open(":memory:", &home)?;
    center.scan(&home, false, 1)?;
    let page = center
        .engine()
        .search_sessions(&SessionQuery::new("last"), 1)?;
    let w = center
        .engine()
        .session_window(page.items[0].occurrence, 3, 3)?;
    assert_eq!(w.session, "s");
    assert_eq!(w.total, 2);
    assert_eq!(w.messages[0].content, "first");
    assert_eq!(w.matched, 1);
    Ok(())
}
