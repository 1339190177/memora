#![cfg(feature = "code")]
use anyhow::Result;
use memora::{
    Kind, MemoraService, Proposal, Review,
    code::NavigationSession,
    runtime::{TaskContext, TaskRequest},
};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
}

fn fixture(root: &Path) -> Result<()> {
    git(root, &["init", "-q"]);
    fs::create_dir(root.join("tests"))?;
    fs::write(root.join("pay.rs"), "pub fn retry_payment() -> u8 { 1 }")?;
    fs::write(
        root.join("charge.rs"),
        "pub fn charge() -> u8 { retry_payment() }",
    )?;
    fs::write(
        root.join("tests/pay.rs"),
        "fn test_retry_payment() {assert_eq!(retry_payment(),2);}",
    )?;
    fs::write(
        root.join("README.md"),
        "# Payment guide\nAlways call retry_payment.",
    )?;
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Add payment"]);
    fs::write(root.join("pay.rs"), "pub fn retry_payment() -> u8 { 2 }")?;
    git(
        root,
        &[
            "commit",
            "-qam",
            "Change payment retry",
            "-m",
            "避免重复支付 during timeout",
        ],
    );
    Ok(())
}

fn task(
    db: &MemoraService,
    nav: &mut NavigationSession,
    q: &str,
    budget: usize,
    sessions: bool,
) -> Result<TaskContext> {
    let pack = db.task_context(
        TaskRequest {
            query: q,
            intent: "auto",
            budget,
            sessions,
            semantic: false,
            workspace: "default",
        },
        nav,
        50,
    )?;
    assert_eq!(serde_json::to_vec(&pack)?.len(), pack.used_bytes);
    assert!(pack.used_bytes <= budget);
    Ok(pack)
}

fn proposal(text: &str) -> Proposal {
    Proposal {
        kind: Kind::Decision,
        content: text.into(),
        valid_until: None,
        topic: None,
        replaces: None,
    }
}

#[test]
fn task_links_live_sources_to_history_and_only_approved_rules() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let active = db.propose("review", proposal("retry_payment must use jitter"), 1)?;
    db.review(active, Review::Approve, "owner", 2)?;
    let pending = db.propose("review", proposal("retry_payment private_pending"), 3)?;
    db.connection().execute(
        "INSERT INTO evidence VALUES(?,'codex','a.jsonl','1','user',NULL,'test',1)",
        [pending],
    )?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "why retry_payment", 4096, false)?;
    assert_eq!(pack.intent, "why");
    let delta = &pack.evidence[0]["history"]["files"][0];
    assert_eq!(delta["added"], 1);
    assert_eq!(delta["removed"], 1);
    assert_eq!(pack.evidence[0]["source"], "commit");
    assert_eq!(
        pack.evidence[0]["history"]["commit"],
        pack.head.as_ref().unwrap().as_str()
    );
    let text = serde_json::to_string(&pack)?;
    for key in [
        "避免重复支付",
        "body_changed",
        "pay.rs",
        "charge.rs",
        "tests/pay.rs",
        "README.md",
        "approved_memory",
        "jitter",
    ] {
        assert!(text.contains(key), "{key} missing: {text}");
    }
    assert!(!text.contains("private_pending"));
    let limited = task(&db, &mut nav, "should retry_payment", 1024, false)?;
    assert_eq!(limited.evidence[0]["source"], "approved_memory");
    assert!(limited.omitted > 0);
    let local = task(&db, &mut nav, "retry_payment", 8192, true)?;
    assert!(local.evidence.iter().any(|v| v["source"] == "local_session"
        && v["excerpt"].as_str().unwrap().contains("private_pending")));
    db.review(active, Review::Revoke, "owner", 4)?;
    let next = task(&db, &mut nav, "为什么避免重复支付", 4096, false)?;
    assert_eq!(next.intent, "why");
    assert!(next.evidence.iter().any(|e| e["path"] == "pay.rs"));
    assert!(next.evidence.iter().any(|e| e["source"] == "commit"));
    assert!(!serde_json::to_string(&next)?.contains("jitter"));
    let same = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(!serde_json::to_string(&same)?.contains("jitter"));
    assert!(task(&db, &mut nav, "retry_payment", 1023, false).is_err());
    Ok(())
}

#[test]
fn branch_changes_and_dirty_files_invalidate_handles_and_prune_lineage() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    fixture(path)?;
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let before = task(&db, &mut nav, "retry_payment", 4096, false)?;
    let handle = |pack: &TaskContext| {
        pack.evidence
            .iter()
            .find(|v| v["path"] == "pay.rs")
            .unwrap()["handle"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let old = handle(&before);
    let read = |s: &NavigationSession, h: &str| s.read(&db.engine().code_index(), h, 0, 1024);
    assert!(read(&nav, &old)?.text.contains("{ 2 }"));
    git(
        path,
        &["commit", "--allow-empty", "-qm", "Only a revision changed"],
    );
    assert!(read(&nav, &old).is_err());
    git(path, &["checkout", "-q", "--detach", "HEAD~2"]);
    let after = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert_ne!(before.head, after.head);
    assert!(!serde_json::to_string(&after)?.contains("避免重复支付"));
    let fresh = handle(&after);
    assert!(read(&nav, &fresh)?.text.contains("{ 1 }"));
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 3 }")?;
    assert!(read(&nav, &fresh).is_err());
    let dirty = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(read(&nav, &handle(&dirty))?.text.contains("{ 3 }"));
    fs::write(path.join(".gitignore"), "/pay.rs\n")?;
    assert!(read(&nav, &handle(&dirty)).is_err());
    let hidden = task(&db, &mut nav, "retry_payment", 4096, false)?;
    assert!(!hidden.evidence.iter().any(|v| v["path"] == "pay.rs"));
    Ok(())
}

#[test]
fn strength_counts_live_independent_sessions_and_preserves_review() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let question = db.propose("model", proposal("Should payment use retries?"), 1)?;
    db.connection().execute(
        "INSERT INTO evidence VALUES(?,'codex','q','1','user',NULL,'test',1)",
        [question],
    )?;
    let weak = db.explain(question, 2)?.strength;
    assert_eq!(weak.explicit, 0);
    assert!(weak.indirect > 0);
    assert_eq!(weak.bonus(), 0);
    let id = db.propose("model", proposal("payment must use retries"), 1)?;
    let add = |path: &str, pos: &str, role: &str| {
        db.connection().execute(
            "INSERT INTO evidence VALUES(?,'codex',?,?,?,NULL,'test',1)",
            rusqlite::params![id, path, pos, role],
        )
    };
    add("a", "1", "assistant")?;
    add("a", "2", "assistant")?;
    let weak = db.explain(id, 2)?.strength;
    assert_eq!(weak.observations, 1);
    assert_eq!(weak.bonus(), 0);
    add("b", "1", "assistant")?;
    let repeat = db.explain(id, 2)?.strength;
    assert!(repeat.bonus() > 0);
    add("a", "3", "user")?;
    let direct = db.explain(id, 2)?.strength;
    assert!(direct.bonus() > repeat.bonus());
    assert_eq!(direct.observations, 1);
    db.connection()
        .execute("UPDATE evidence SET live=0 WHERE path='a'", [])?;
    assert_eq!(db.explain(id, 2)?.strength.bonus(), 0);
    assert!(
        db.recall(&memora::ContextRequest::new("payment", 4096), 3)?
            .selected
            .is_empty()
    );
    Ok(())
}

#[test]
fn unborn_head_and_empty_commits_expire_navigation_and_compact_pages() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 1 }")?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let engine = db.engine();
    let opts = || NavigationOptions {
        semantic: false,
        ..Default::default()
    };
    let budget = || Budget::new(None, Some(4096));
    for message in ["first", "second"] {
        engine.code_index().refresh()?;
        let normal = nav.navigate(engine.code_index(), "retry_payment", opts())?;
        let compact = nav.compact(engine.code_index(), "retry_payment", opts(), budget()?)?;
        let handles = [
            &normal.entries[0].handle,
            &compact.entries[0].ranges[0].handle,
        ];
        for h in handles {
            nav.read(&engine.code_index(), h, 0, 1024)?;
        }
        git(path, &["commit", "--allow-empty", "-qm", message]);
        for h in handles {
            assert!(nav.read(&engine.code_index(), h, 0, 1024).is_err());
        }
        assert!(
            nav.additional(&engine.code_index(), &compact.context_id, budget()?)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn task_keeps_distant_fields_and_reads_under_both_limits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    let body = format!(
        "struct Config {{ retry_timeout: u64 }}\nimpl Config {{\nfn set(&mut self, ms: u64) {{ self.retry_timeout = ms; }}\n{}fn check(&self) -> bool {{ self.retry_timeout > 0 }}\n}}",
        "// unrelated logging detail\n".repeat(500)
    );
    fs::write(path.join("config.rs"), body)?;
    fs::write(
        path.join("config_test.rs"),
        "fn test_retry_timeout() { assert!(Config::new().check()); }",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for cap in [512, 1024, 4096] {
        let pack = db.task_context_with_tokens(
            TaskRequest {
                query: "重试超时配置的写入、读取和测试",
                intent: "what",
                budget: 4096,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            &mut nav,
            5,
            Some(cap),
        )?;
        let text = serde_json::to_string(&pack)?;
        assert!(pack.used_bytes <= 4096 && pack.used_bytes == text.len());
        assert!(memora::code::token_count(&text) <= cap);
        assert!(
            text.contains("self.retry_timeout = ms") && text.contains("self.retry_timeout > 0"),
            "{text}"
        );
        assert!(text.contains("assert!"));
        let mut lines = std::collections::HashSet::new();
        for e in &pack.evidence {
            let s = nav.read(
                &db.engine().code_index(),
                e["handle"].as_str().unwrap(),
                0,
                4096,
            )?;
            assert_eq!(s.text, e["excerpt"]);
            for n in s.start..=s.end {
                assert!(lines.insert((s.path.clone(), n)));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn lineage_embedding_cache_reuses_only_identical_visible_summaries() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let db = MemoraService::open(":memory:", root.path())?;
    let engine = db.engine();
    let calls = AtomicUsize::new(0);
    let encoder = |_: u16, t: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        let mut v = vec![0.; memora_model::DIM];
        v[usize::from(t.contains("避免重复支付") || t.contains("idempotency"))] = 1.;
        memora_model::Unit::new(v)
    };
    let index = engine.code_index().with_query_encoder(&encoder);
    index.refresh()?;
    let head = memora::code::GitRepo::open(db.project())?.resolve("HEAD")?;
    let mut changes = index.lineage(&head)?;
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(changes[0].similarity, Some(1.));
    assert_eq!(changes[1].similarity, Some(0.));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    changes[0].rationale.clear();
    assert!(index.rank_lineage(&mut changes, "idempotency"));
    assert_eq!(calls.load(Ordering::Relaxed), 6);
    assert_eq!(changes[0].similarity, Some(0.));
    let offline = engine
        .code_index()
        .with_query_encoder(&|_, _| anyhow::bail!("offline"));
    assert!(!offline.rank_lineage(&mut changes, "idempotency"));
    assert!(changes.iter().all(|c| c.similarity.is_none()));
    Ok(())
}

#[test]
fn task_connects_nested_assertions_to_code_after_a_guard() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("quota.rs"),
        format!(
            r#"fn can_send(n: usize) -> bool {{
    if n == 0 {{
        return false;
    }}
    n < 17
}}
{}
#[test]
fn quota_boundary() {{
    for n in 1..10 {{
        assert!(can_send(n));
    }}
    assert!(!can_send(17));
}}
"#,
            "// filler\n".repeat(300)
        ),
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "quota boundary test assertion", 1600, false)?;
    let text = serde_json::to_string(&pack)?;
    assert!(
        text.contains("n < 17") && text.contains("assert!(!can_send(17))"),
        "{text}"
    );
    Ok(())
}

#[test]
fn task_skips_oversize_line_and_preserves_the_selected_handle() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("quota.rs"),
        format!(
            "pub fn check_quota() {{ /* {} */ }}\npub fn check_quota_again() {{ check_quota(); }}\n",
            "padding ".repeat(160)
        ),
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let pack = task(&db, &mut nav, "quota.rs check_quota", 1024, false)?;
    let row = pack
        .evidence
        .iter()
        .find(|r| r["path"] == "quota.rs")
        .unwrap();
    assert_eq!(row["start"], 2);
    assert!(pack.omitted_lines > 0);
    let read = nav.read(
        &db.engine().code_index(),
        row["handle"].as_str().unwrap(),
        0,
        1024,
    )?;
    assert_eq!(read.text, row["excerpt"]);
    Ok(())
}

#[test]
fn task_session_rechecks_same_size_edits_ignored_files_and_database_rows() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    fixture(path)?;
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let lookup = |nav: &mut NavigationSession| -> Result<String> {
        let result = task(&db, nav, "retry_payment", 4096, false)?;
        Ok(result
            .evidence
            .iter()
            .filter(|v| v["path"] == "pay.rs")
            .filter_map(|v| v["excerpt"].as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    };
    assert!(lookup(&mut nav)?.contains("{ 2 }"));
    fs::write(path.join("pay.rs"), "pub fn retry_payment() -> u8 { 4 }")?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    db.connection()
        .execute("DELETE FROM code_file WHERE path='pay.rs'", [])?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    fs::write(path.join(".gitignore"), "pay.rs\n")?;
    assert!(lookup(&mut nav)?.is_empty());
    fs::write(path.join(".gitignore"), "")?;
    assert!(lookup(&mut nav)?.contains("{ 4 }"));
    Ok(())
}

#[test]
fn task_rejects_changed_visibility_before_issuing_any_handles() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    fs::write(
        root.path().join("settings.json"),
        r#"{"retry_payment":true}"#,
    )?;
    git(root.path(), &["add", "settings.json"]);
    let db = MemoraService::open(":memory:", root.path())?;
    let engine = db.engine();
    let mut nav = NavigationSession::default();
    let (plan, _) = nav.prepare_task(engine.code_index(), "retry_payment", false, |_| None)?;
    let page = plan.page(0..1)?;
    fs::write(root.path().join(".gitignore"), "settings.json\n")?;
    assert!(plan.issue(&mut nav, 0..1).is_err());
    assert!(
        nav.read(
            &engine.code_index(),
            &page.entries[0].ranges[0].handle,
            0,
            200
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn task_records_vitality_only_for_returned_memories() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let text = format!(
        "retry_payment must use jitter. {}",
        "Policy detail. ".repeat(42)
    );
    let id = db.propose("review", proposal(&text), 1)?;
    db.review(id, Review::Approve, "owner", 2)?;
    let query = "should retry_payment";
    let candidates = db
        .engine()
        .recall(&memora::ContextRequest::new(query, 1024), 50)?;
    assert!(candidates.selected.contains(&id));
    let mut nav = NavigationSession::default();
    let small = task(&db, &mut nav, query, 1024, false)?;
    assert!(small.evidence.iter().all(|v| v["id"] != id));
    assert!(db.vitality(id)?.is_empty());
    let large = task(&db, &mut nav, query, 4096, false)?;
    assert!(large.evidence.iter().any(|v| v["id"] == id));
    assert_eq!(db.vitality(id)?.len(), 1);
    Ok(())
}

#[test]
fn compact_pairs_named_python_test_with_visible_method() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_records.py"),
        "class TestReader:\n    def test_value(self):\n        assert self.reader.decode() == 7\n",
    )?;
    fs::write(
        path.join("records.py"),
        "class Reader:\n    def decode(self):\n        return 7\n",
    )?;
    fs::write(
        path.join("other.py"),
        "class Other:\n    def decode(self):\n        return 9\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let query = "Which method is under test in tests.test_records.TestReader.test_value and what does it assert?";
    let page = || {
        NavigationSession::default().compact(
            engine.code_index(),
            query,
            NavigationOptions {
                semantic: false,
                ..Default::default()
            },
            Budget::new(Some(1024), None)?,
        )
    };
    let result = page()?;
    let rendered = serde_json::to_string(&result)?;
    assert!(rendered.contains("assert self.reader.decode()"));
    assert!(rendered.contains("records.py") && rendered.contains("return 7"));
    fs::write(
        path.join("records.py"),
        "class Reader:\n    def decode(self):\n        return 8\n",
    )?;
    assert!(!page()?.entries.iter().any(|e| e.path == "records.py"));
    Ok(())
}

#[test]
fn compact_shows_both_owners_for_an_ambiguous_python_call() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_views.py"),
        "class TestView:\n    def test_layout(self):\n        assert self.widget.layout(4) == 2\n",
    )?;
    for name in ["Grid", "List"] {
        let gap = "    # unrelated\n".repeat(75);
        fs::write(
            path.join(format!("{name}.py")),
            format!("class {name}:\n{gap}    def layout(self, size):\n        return size // 2\n"),
        )?;
    }
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let result = NavigationSession::default().compact(
        engine.code_index(),
        "What method does test tests.test_views.TestView.test_layout assert?",
        NavigationOptions {
            semantic: false,
            ..Default::default()
        },
        Budget::new(Some(1024), None)?,
    )?;
    for name in ["Grid", "List"] {
        let entry = result
            .entries
            .iter()
            .find(|f| f.path == format!("{name}.py"))
            .unwrap();
        assert!(entry.ranges.iter().any(|r| r.start == 1));
        assert!(entry.ranges.iter().any(|r| r.text.contains("def layout")));
    }
    Ok(())
}

#[test]
fn asserted_property_precedes_setup_and_allows_follow_up() -> Result<()> {
    use memora::code::{Budget, NavigationOptions};
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::create_dir(path.join("tests"))?;
    fs::write(
        path.join("tests/test_window.py"),
        "class TestWindow:\n    def test_default_width(self):\n        view = Window.open()\n        assert isinstance(view.width, int)\n",
    )?;
    fs::write(
        path.join("window.py"),
        "class Window:\n    @classmethod\n    def open(cls):\n        return cls()\n    @property\n    def width(self):\n        return 42\n",
    )?;
    fs::write(
        path.join("other.py"),
        "class Other:\n    @property\n    def width(self):\n        return 99\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let engine = db.engine();
    engine.code_index().refresh()?;
    let mut session = NavigationSession::default();
    let page = session.compact(
        engine.code_index(),
        "Which property is under test in tests.test_window.TestWindow.test_default_width?",
        NavigationOptions {
            semantic: false,
            ..Default::default()
        },
        Budget::new(Some(4096), None)?,
    )?;
    let text = serde_json::to_string(&page)?;
    assert!(
        text.contains("assert isinstance(view.width")
            && text.contains("@property")
            && text.contains("return 42")
    );
    assert!(!text.contains("def open") && !text.contains("return 99"));
    let more = session.additional(
        &engine.code_index(),
        &page.context_id,
        Budget::new(Some(4096), None)?,
    )?;
    let text = serde_json::to_string(&more)?;
    assert!(text.contains("def open") && !text.contains("return 42"));
    fs::write(path.join("window.py"), "class Window: pass\n")?;
    assert!(
        session
            .additional(
                &engine.code_index(),
                &page.context_id,
                Budget::new(Some(4096), None)?
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn task_charges_escaped_source_and_unicode_paths_with_both_limits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    let name = format!("{}.py", "计算".repeat(16));
    let source = (0..16)
        .map(|i| {
            format!("def encode_chunk_{i}(x):\n    s = '\\\\n' + str(x)\n    return s + '\"'\n\n")
        })
        .collect::<String>();
    fs::write(path.join(&name), &source)?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for (budget, cap) in [(1024, 4096), (8192, 512)] {
        let pack = db.task_context_with_tokens(
            TaskRequest {
                query: "encode chunk",
                intent: "what",
                budget,
                sessions: false,
                semantic: false,
                workspace: "default",
            },
            &mut nav,
            50,
            Some(cap),
        )?;
        let wire = serde_json::to_string(&pack)?;
        assert_eq!(wire.len(), pack.used_bytes);
        assert!(wire.len() <= budget && memora::code::token_count(&wire) <= cap);
        assert!(!pack.evidence.is_empty() && pack.omitted_lines > 0);
        for row in &pack.evidence {
            assert_eq!(row["path"], name);
            let read = nav.read(
                &db.engine().code_index(),
                row["handle"].as_str().unwrap(),
                0,
                8192,
            )?;
            assert_eq!(read.text, row["excerpt"]);
            assert!(source.contains(&read.text));
        }
    }
    Ok(())
}

#[test]
fn history_and_source_share_the_wire_budget_only_when_requested() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    for n in 0..12 {
        fs::write(
            path.join(format!("ledger_{n}.py")),
            format!("def settle_{n}():\n    return {n}\n"),
        )?;
    }
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "Atomic ledger settlement"]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    for budget in [1024, 8192] {
        let history = task(&db, &mut nav, "why ledger settlement", budget, false)?;
        let change = &history.evidence[0]["history"];
        let count = change["files"].as_array().unwrap().len();
        assert!(count > 0);
        assert_eq!(change["partial"], count < 12);
        assert_eq!(count == 12, budget == 8192);
        assert!(history.evidence.iter().any(|v| v["path"].is_string()));
        let source = task(&db, &mut nav, "ledger settlement", budget, false)?;
        assert!(source.evidence[0]["path"].is_string());
        if budget == 8192 {
            assert!(source.evidence.iter().any(|v| v["source"] == "commit"));
        }
    }
    Ok(())
}
#[test]
fn mixed_intent_preserves_source_rules_and_commit_within_budget() -> Result<()> {
    let root = tempfile::tempdir()?;
    fixture(root.path())?;
    let mut db = MemoraService::open(":memory:", root.path())?;
    let active = db.propose("review", proposal("retry_payment must use jitter"), 1)?;
    db.review(active, Review::Approve, "owner", 2)?;
    let mut nav = NavigationSession::default();
    for query in [
        "Why change retry_payment and what should we do now?",
        "为什么修改 retry_payment？按现在的规范应怎么改？",
    ] {
        for budget in [1024, 2048] {
            let pack = db.task_context_with_tokens(
                TaskRequest {
                    query,
                    intent: "auto",
                    budget,
                    sessions: false,
                    semantic: false,
                    workspace: "default",
                },
                &mut nav,
                50,
                Some(512),
            )?;
            let wire = serde_json::to_string(&pack)?;
            assert_eq!(pack.used_bytes, wire.len());
            assert!(pack.used_bytes <= budget && memora::code::token_count(&wire) <= 512);
            assert_eq!(pack.intent, "what");
            assert_eq!(pack.evidence[0]["source"], "code");
            assert!(
                pack.evidence
                    .iter()
                    .any(|e| e["source"] == "approved_memory" && e["id"] == active)
            );
            assert!(
                pack.evidence.iter().any(|e| e["source"] == "commit"
                    && e["history"]["commit"] == pack.head.as_deref().unwrap()),
                "{wire}"
            );
        }
    }
    Ok(())
}

#[test]
fn mixed_intent_keeps_history_when_available_without_requiring_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    git(path, &["init", "-q"]);
    fs::write(
        path.join("cache.py"),
        "def cachePolicy(key):\n    return key\n",
    )?;
    fs::write(
        path.join("cache.rs"),
        "pub fn cachePolicy(key: usize) -> usize { key }\n",
    )?;
    git(path, &["add", "."]);
    let db = MemoraService::open(":memory:", path)?;
    let mut nav = NavigationSession::default();
    let queries = [
        "Why choose cachePolicy and what should we change?",
        "为什么选择 cachePolicy？按现在的规范应怎么改？",
    ];
    for committed in [false, true] {
        if committed {
            git(path, &["commit", "-qm", "choose cachePolicy cache design"]);
        }
        for query in queries {
            for budget in [1024, 2048] {
                let pack = task(&db, &mut nav, query, budget, false)?;
                assert_eq!(pack.intent, "what");
                assert_eq!(pack.evidence[0]["source"], "code");
                assert_eq!(
                    pack.evidence.iter().any(|e| e["source"] == "commit"),
                    committed,
                    "{query} {budget}"
                );
            }
        }
    }
    Ok(())
}
