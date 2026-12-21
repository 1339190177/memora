//! Frozen quality expectations. Return ordinary misses to the runner so any
//! panic (including a malformed fixture or a search bug) still fails CI.
use super::*;

macro_rules! check {
    ($ok:expr $(,)?) => {
        check!($ok, "");
    };
    ($ok:expr, $msg:literal $(,)?) => {
        if !$ok {
            return Err(format!(
                "retrieval mismatch at line {}: {} {}",
                line!(),
                stringify!($ok),
                format_args!($msg)
            ));
        }
    };
}

macro_rules! check_eq {
    ($actual:expr, $expected:expr $(,)?) => {
        check_eq!($actual, $expected, "");
    };
    ($actual:expr, $expected:expr, $msg:literal $(,)?) => {
        match (&$actual, &$expected) {
            (actual, expected) if actual != expected => {
                return Err(format!(
                    "retrieval mismatch at line {}: expected {expected:?}, got {actual:?} {}",
                    line!(),
                    format_args!($msg)
                ));
            }
            _ => {}
        }
    };
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn profile_plans_are_bounded_and_respect_the_router() -> Result<(), String> {
    let idx = index(false);
    check_eq!(
        idx.plan("knowledge.query then knowledge.inspect then memory.explain"),
        ["knowledge.query", "knowledge.inspect", "memory.explain"]
    );
    check_eq!(
        idx.plan("Who is the author of the domain knowledge?"),
        ["knowledge.query", "knowledge.inspect", "memory.explain"]
    );
    check_eq!(idx.plan("checkpoint.show"), ["checkpoint.show"]);
    check_eq!(idx.plan("checkpoint."), idx.preload("checkpoint."));
    check!(idx.plan("delete latest checkpoint").is_empty());
    let plan = idx.plan("Show the latest checkpoint and session handoff");
    check!(plan.contains(&"checkpoint.list") && plan.contains(&"session_handoff.list"));
    check!(plan.len() <= SHORTLIST);
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| t.name != "knowledge.inspect");
    let idx = Index::new(tools);
    check!(
        !idx.plan("Who is the author of the domain knowledge?")
            .contains(&"knowledge.inspect")
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn contributors_need_the_memory_detail_slot() -> Result<(), String> {
    let idx = index(false);
    for query in [
        "Which project memory contributor wrote the policy and what does the domain knowledge say?",
        "请查领域知识中的存储层名称和项目记忆的贡献者",
    ] {
        check_eq!(
            idx.plan(query),
            ["knowledge.query", "memory.list", "memory.explain"]
        );
    }
    check!(
        idx.plan("Look up the aliases in domain knowledge")
            .contains(&"knowledge.query")
    );
    let write = "查询存储桶名称并存储项目记忆";
    check_eq!(idx.plan(write), idx.preload(write));
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| t.name != "memory.explain");
    check!(
        !Index::new(tools)
            .plan("Who wrote the project memory and domain knowledge?")
            .contains(&"memory.explain")
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn requested_summary_fields_are_reads() -> Result<(), String> {
    let idx = index(false);
    for query in [
        "Show the latest session handoff summary",
        "最近的会话交接摘要是什么？",
        "帮我核对最近的会话交接中的幂等键。",
        "Which idempotency key belongs to the newest session handoff?",
    ] {
        let plan = idx.plan(query);
        check!(plan.contains(&"session_handoff.list"), "{plan:?}");
        check!(plan.iter().all(|n| idx.planner.reads.contains(*n)));
    }
    for query in [
        "Create a session handoff",
        "接手最近的会话交接",
        "checkpoint.list",
        "handoff.",
    ] {
        check_eq!(idx.plan(query), idx.preload(query));
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn implicit_paths_are_enabled_reads_with_matching_required_arguments() -> Result<(), String> {
    let all = index(true);
    for (task, expected) in [
        (
            "Show files from the latest checkpoint",
            vec!["checkpoint.show", "checkpoint.list"],
        ),
        ("Show checkpoint changes id=wc_123", vec!["checkpoint.show"]),
        (
            "Show latest checkpoint files limit=2",
            vec!["checkpoint.show", "checkpoint.list"],
        ),
        (
            "Show latest checkpoint files topic=wc_unrelated",
            vec!["checkpoint.show", "checkpoint.list"],
        ),
        ("Show checkpoint changes wc_abc", vec!["checkpoint.show"]),
        ("show checkpoint.show", vec!["checkpoint.show"]),
        ("read source by handle", vec!["code.read", "code.context"]),
        ("read source by handle handle=h1", vec!["code.read"]),
    ] {
        check_eq!(all.preload(task), expected, "{task}");
    }
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| t.name != "checkpoint.list");
    check_eq!(
        Index::new(tools).preload("show files from the latest checkpoint"),
        ["checkpoint.show"]
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn complete_read_sets_and_unrelated_requests() -> Result<(), String> {
    for index in [index(false), index(true)] {
        for row in [
            include_str!("../../../../eval/toolsearch/completeness.tsv"),
            include_str!("../../../../eval/toolsearch/completeness-blind.tsv"),
            include_str!("../../../../eval/toolsearch/completeness-mixed.tsv"),
        ]
        .into_iter()
        .flat_map(|suite| suite.lines().skip(1))
        {
            let (_, rest) = row.split_once('\t').unwrap();
            let (expected, task) = rest.split_once('\t').unwrap();
            let page = index.search(task);
            for names in [
                &index.preload(task)[..],
                &page.names[..page.names.len().min(SHORTLIST)],
            ] {
                if expected == "-" {
                    check!(names.is_empty(), "{row}: {names:?}");
                } else {
                    check!(
                        expected.split(',').all(|name| names.contains(&name)),
                        "{row}: {names:?}"
                    );
                    check!(
                        names.iter().all(|name| index.planner.reads.contains(*name)),
                        "{row}: {names:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn preload_includes_both_read_steps_without_promoting_writes() -> Result<(), String> {
    let index = index(true);
    for task in [
        "checkpoint.list then checkpoint.show",
        "checkpoint.list 然后 checkpoint.show",
    ] {
        check_eq!(index.preload(task), ["checkpoint.show", "checkpoint.list"]);
        check_eq!(index.search(task).names, ["checkpoint.show"]);
    }
    check_eq!(
        index.preload("find the recent checkpoint then show its changed file"),
        ["checkpoint.show", "checkpoint.list"]
    );
    check_eq!(
        index.preload("先查询领域知识然后查看来源"),
        ["knowledge.inspect", "knowledge.query"]
    );
    check_eq!(
        index.preload("memory.store then memory.list"),
        ["memory.list"]
    );
    check_eq!(
        index.preload("memory.list then memory.store"),
        ["memory.store"]
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn workflow_paraphrases_agree_on_the_final_read() -> Result<(), String> {
    for index in [index(false), index(true)] {
        for row in include_str!("../../../../eval/toolsearch/workflow-intents.tsv")
            .lines()
            .skip(1)
        {
            let mut fields = row.split('\t');
            let (_, target, task) = (
                fields.next(),
                fields.next().unwrap(),
                fields.next().unwrap(),
            );
            let expected = match target {
                "checkpoint.show" => vec![target, "checkpoint.list"],
                "knowledge.inspect" => vec![target, "knowledge.query"],
                _ => vec![target],
            };
            check_eq!(index.preload(task), expected, "{task}");
            check_eq!(index.search(task).names.first(), Some(&target), "{task}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn explicit_actions_take_precedence_over_implicit_details() -> Result<(), String> {
    let idx = index(true);
    for (task, target) in [
        (
            "list checkpoints then show the function definition",
            "code.def",
        ),
        ("list checkpoints then read source by handle", "code.read"),
        ("list checkpoints then show code.history", "code.history"),
        ("list checkpoints then search source", "code.search"),
        ("list work items then show its version", "handoff.get"),
        (
            "list session handoffs then inspect the first handoff",
            "session_handoff.get",
        ),
        (
            "list checkpoints then display changed files",
            "checkpoint.show",
        ),
        (
            "list checkpoints then inspect that checkpoint",
            "checkpoint.show",
        ),
        ("list checkpoints then view the latest", "checkpoint.show"),
        ("list checkpoints then export it", "checkpoint.export"),
        (
            "list checkpoints then show the memory author",
            "memory.explain",
        ),
        ("先查询领域知识随后查看记忆的来源", "memory.explain"),
        (
            "list work item handoffs then cancel the latest one",
            "handoff.cancel",
        ),
        (
            "list checkpoints then list session handoffs then inspect the first one",
            "session_handoff.get",
        ),
    ] {
        check_eq!(idx.search(task).names.first(), Some(&target), "{task}");
        check_eq!(idx.preload(task).first(), Some(&target), "{task}");
    }
    for task in [
        "list checkpoints then delete it",
        "list checkpoints then show code.nonexistent",
        "list checkpoints then show the weather",
        "list checkpoints then show the latest weather",
        "打开浏览器下载附件",
        "查找机票",
        "list checkpoints then frobnicate it",
    ] {
        check!(idx.search(task).names.is_empty(), "{task}");
        check!(idx.preload(task).is_empty(), "{task}");
    }
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| t.name != "checkpoint.show");
    let restricted = Index::new(tools);
    check!(
        restricted
            .preload("list checkpoints then inspect it")
            .is_empty()
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn localized_memory_query() -> Result<(), String> {
    let restricted = index(false);
    check_eq!(
        restricted.search("列出已批准的记忆").names.first().copied(),
        Some("memory.list")
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn inline_arguments_preserve_adjacent_intent() -> Result<(), String> {
    let index = index(true);
    for (query, target) in [
        ("按expected_version=12取消工作项交接", "handoff.cancel"),
        ("用limit=10列出记忆", "memory.list"),
        ("查看工作项状态handoff_id=delete", "handoff.get"),
        ("read source by handle offset=32", "code.read"),
    ] {
        check_eq!(index.search(query).names.first(), Some(&target), "{query}");
    }
    check!(index.search("id=42 expected_version=3").names.is_empty());
    check_eq!(
        without_assignments("list memories topic=42删除", &index.numeric),
        "list memories"
    );
    check_eq!(
        without_assignments("按limit=8查找 topic=memory.store", &index.numeric),
        "按 查找"
    );
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn inspect_ambiguous_handoffs_and_keep_explicit_actions() -> Result<(), String> {
    let idx = index(true);
    for (query, target) in [
        ("会话交接记录", "session_handoff.get"),
        ("session handoff records", "session_handoff.get"),
        ("工作项交接记录", "handoff.get"),
        ("查看会话交接记录", "session_handoff.get"),
        ("生成会话交接摘要", "session_handoff.create"),
        ("cancel a session handover", "session_handoff.cancel"),
        (
            "locate files and signatures then return the handle",
            "code.context",
        ),
        (
            "locate relevant files then read source by handle",
            "code.read",
        ),
    ] {
        check_eq!(idx.search(query).names.first(), Some(&target), "{query}");
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn symbol_names_do_not_override_the_requested_operation() -> Result<(), String> {
    let enabled = index(true);
    for (query, expected) in [
        ("解释函数 parse_index。", "code.explain"),
        ("查看函数 parse_index 的语义变更历史。", "code.history"),
        ("Explain function `delete_memory`", "code.explain"),
        ("code index coverage", "code.health"),
        ("session_handoff.get", "session_handoff.get"),
    ] {
        check_eq!(
            enabled.search(query).names.first().copied(),
            Some(expected),
            "{query}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn distinguish_operations_from_context() -> Result<(), String> {
    let enabled = index(true);
    for query in [
        "create a GitHub pull request",
        "merge this PR",
        "新建合并请求",
        "list checkpoints then push a commit",
        "show local weather",
        "查询飞机票",
        "read memory then create a pull request",
    ] {
        check!(enabled.search(query).names.is_empty(), "{query}");
    }
    for (query, expected) in [
        ("create a checkpoint for PR 4", "checkpoint.record"),
        ("查找合并请求关联的检查点", "checkpoint.for_pr"),
        ("查找已合并 PR 的检查点", "checkpoint.for_pr"),
        ("inbound CALLS for a symbol", "code.neighbors"),
        ("list memories topic=delete", "memory.list"),
        ("accept work item then renew the lease", "handoff.renew"),
        (
            "list checkpoints then recall project rules",
            "memory.recall",
        ),
        ("先列出工作项然后读取会话交接", "session_handoff.get"),
        ("list checkpoints then export", "checkpoint.export"),
        ("查看工作项版本，不要取消", "handoff.get"),
        ("blast radius symbol", "code.impact"),
        ("call graph upstream callers impact", "code.impact"),
        ("沿调用图往上游查两层", "code.impact"),
        ("call graph", "code.explain"),
        ("调用图", "code.explain"),
        ("callee", "code.explain"),
        (
            "import a portable session handoff",
            "session_handoff.import",
        ),
        ("list outgoing IMPORTS for a class", "code.neighbors"),
    ] {
        check_eq!(
            enabled.search(query).names.first(),
            Some(&expected),
            "{query}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn frozen_discovery_regressions() -> Result<(), String> {
    let default = index(false);
    let code = index(true);
    for line in [
        include_str!("../../../../eval/toolsearch/cases.tsv"),
        include_str!("../../../../eval/toolsearch/holdout.tsv"),
        include_str!("../../../../eval/toolsearch/challenge.tsv"),
        include_str!("../../../../eval/toolsearch/paraphrase.tsv"),
        include_str!("../../../../eval/toolsearch/unseen.tsv"),
    ]
    .into_iter()
    .flat_map(|suite| suite.lines().skip(1))
    {
        let mut fields = line.splitn(3, '\t');
        let index = match fields.next().unwrap() {
            "code" => &code,
            "default" => &default,
            _ => panic!("unknown test mode: {line}"),
        };
        let target = fields.next().unwrap();
        let query = fields.next().unwrap();
        let names = index.search(query).names;
        if target == "-" {
            check!(names.is_empty(), "{line}: {names:?}");
        } else {
            check_eq!(names.first(), Some(&target), "{line}: {names:?}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn paraphrased_actions_stay_on_the_first_page() -> Result<(), String> {
    let default = index(false);
    let code = index(true);
    for suite in [
        include_str!("../../../../eval/toolsearch/transfer.tsv"),
        include_str!("../../../../eval/toolsearch/fresh.tsv"),
        include_str!("../../../../eval/toolsearch/conversation.tsv"),
        include_str!("../../../../eval/toolsearch/generalization.tsv"),
        include_str!("../../../../eval/toolsearch/reworded.tsv"),
        include_str!("../../../../eval/toolsearch/unfamiliar.tsv"),
    ] {
        for row in suite.lines().skip(1) {
            let mut fields = row.splitn(3, '\t');
            let index = if fields.next() == Some("code") {
                &code
            } else {
                &default
            };
            let target = fields.next().unwrap();
            if target != "-" {
                let names = index.search(fields.next().unwrap()).names;
                check!(
                    names.iter().take(SHORTLIST).any(|&n| n == target),
                    "{row}: {names:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "strict retrieval quality suite, reported separately in CI"]
fn rank_by_object_and_action() -> Result<(), String> {
    let index = index(true);
    for (query, expected) in [
        ("列出工作项交接", "handoff.list"),
        ("列出会话交接", "session_handoff.list"),
        ("accept a prepared work item handoff", "handoff.accept"),
        ("accept session handoff", "session_handoff.accept"),
        ("code review: use memory.explain", "memory.explain"),
        ("检查点 PR 关联", "checkpoint.for_pr"),
        ("compare two branches", "code.diff"),
        ("查符号定义", "code.def"),
        ("租约续期", "handoff.renew"),
        ("session handoff export", "session_handoff.export"),
    ] {
        check_eq!(
            index.search(query).names.first(),
            Some(&expected),
            "{query}"
        );
    }
    for (query, target) in [
        ("跨域图谱遍历", "graph.traverse"),
        ("重建跨域图谱", "graph.backfill"),
        ("跨域图谱反向锚定", "graph.anchored"),
        ("记忆反向锚定", "memory.anchored"),
        ("checkpoint for symbol", "checkpoint.for_symbol"),
        (
            "audit the origin of a domain relationship",
            "knowledge.inspect",
        ),
        (
            "direct relationships between domain concepts",
            "knowledge.expand",
        ),
        ("claim the work item", "handoff.accept"),
        (
            "resume a session handed off by a teammate",
            "session_handoff.resume",
        ),
        ("look up a checkpoint by 版本号", "checkpoint.for_commit"),
        ("read source located earlier by handle", "code.read"),
        (
            "show an older implementation of this method",
            "code.history",
        ),
    ] {
        check_eq!(index.search(query).names.first(), Some(&target), "{query}");
    }
    for query in ["handoff", "交接"] {
        let names = index.search(query).names;
        check!(names[..names.len().min(SHORTLIST)].contains(&"handoff.get"));
        check!(names[..names.len().min(SHORTLIST)].contains(&"session_handoff.get"));
    }
    Ok(())
}
