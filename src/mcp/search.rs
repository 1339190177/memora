//! A connection-local search index over enabled tool metadata. The router remains
//! the only source of schemas and the only path to execution.
use super::reads;
use rmcp::model::Tool;
use std::collections::{BTreeSet, HashMap};

struct Posting {
    tool: usize,
    weight: f64,
    operation: bool,
}

pub(super) struct Index {
    names: Vec<String>,
    paths: HashMap<String, &'static reads::ReadPath>,
    postings: HashMap<String, Vec<Posting>>,
    phrases: Vec<String>,
    hybrid: Option<super::hybrid::Hybrid>,
    example_terms: HashMap<String, Vec<usize>>,
    parameters: HashMap<String, Vec<usize>>,
}

pub(super) const SHORTLIST: usize = 3;
pub(super) const PREFIX_PAGE: usize = 8;

pub(super) struct Matches<'a> {
    pub names: Vec<&'a str>,
    pub page_size: usize,
}

// Adaptive signals may reorder lookups, never promote a write or transfer.
// This is a ranking constraint only. Delegation uses the separate grant list.
pub(super) fn rankable_read(name: &str) -> bool {
    name != "tool.search"
        && matches!(
            name.split_once('.').map(|p| p.1),
            Some(
                "list"
                    | "search"
                    | "recall"
                    | "query"
                    | "get"
                    | "show"
                    | "explain"
                    | "inspect"
                    | "expand"
                    | "def"
                    | "neighbors"
                    | "impact"
                    | "history"
                    | "for_commit"
                    | "for_pr"
                    | "for_symbol"
                    | "anchored"
                    | "traverse"
                    | "verify"
                    | "lifecycle"
                    | "read"
                    | "context"
                    | "health"
                    | "capabilities"
                    | "diff"
                    | "commit"
            )
        )
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    const STOP: &[&str] = &[
        "is", "it", "in", "of", "by", "to", "and", "or", "with", "from", "an", "on", "at", "for",
        "the", "this", "which", "what", "where", "how", "are", "my", "please", "only", "id",
        "local",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() > 1 && !STOP.contains(s))
        .map(|w| match w {
            "memories" => "memory",
            "checkpoints" => "checkpoint",
            "handoffs" | "handover" | "handovers" => "handoff",
            "extension" | "extending" => "extend",
            "sessions" => "session",
            "commits" => "commit",
            "symbols" => "symbol",
            "agents" => "agent",
            "items" => "item",
            "contributors" | "contributed" | "contributing" | "contributor" => "contribute",
            "candidates" => "candidate",
            "concepts" => "concept",
            "decisions" => "decision",
            "rules" => "rule",
            "functions" => "function",
            "caller" => "callers",
            "callee" => "callees",
            "methods" => "method",
            "inbound" => "incoming",
            "outbound" => "outgoing",
            "files" => "file",
            "paths" => "path",
            "signatures" => "signature",
            "cancelling" | "canceling" | "cancelled" | "canceled" | "abort" => "cancel",
            "preparing" | "prep" => "prepare",
            "generating" | "generated" => "generate",
            "summarize" | "summarise" | "summaries" => "summary",
            "branches" => "branch",
            "evolved" | "evolution" => "evolve",
            "declared" | "declare" | "declarations" => "declaration",
            "invoke" | "invokes" | "invoked" => "callers",
            "removing" | "removed" => "remove",
            "revisions" => "revision",
            "tags" => "tag",
            "relationships" | "relations" => "relationship",
            "logging" | "logged" => "log",
            "drifted" => "drift",
            "consumed" | "consuming" => "consume",
            "enumerate" => "list",
            "contains" | "containing" => "contain",
            "definitions" | "defined" => "definition",
            _ => w,
        })
}

// Match English words and overlapping Han pairs without a segmenter.
fn example_terms_for(text: &str) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    for word in text
        .split_whitespace()
        .filter(|s| !s.contains('_'))
        .flat_map(words)
    {
        if word.is_ascii() {
            result.insert(word.to_owned());
        } else {
            for (x, y) in word.chars().zip(word.chars().skip(1)) {
                if !x.is_ascii() && !y.is_ascii() {
                    result.insert(format!("{x}{y}"));
                }
            }
        }
    }
    result
}

type Score = (u32, f64);

// A unique operation match or a clear BM25 lead is sufficient. Two
// near-tied actions and scoped requests with no lexical match need help.
fn confident(ranked: &[(&String, Score)]) -> bool {
    match ranked {
        [] => false,
        [(_, (hits, _))] => *hits > 0,
        [(_, (hits, best)), (_, (next_hits, second)), ..] => {
            hits > next_hits || (*hits > 0 && *best >= *second * 1.35)
        }
    }
}

// Aliases stay off the wire. Shared object names distinguish overlapping actions.
fn family(namespace: &str) -> &'static str {
    match namespace {
        "memory" => "记忆 规则",
        "knowledge" => "domain 领域 知识 图谱",
        "graph" => "cross-domain 跨域 图谱 遍历 回填",
        "checkpoint" => "检查点",
        "handoff" => "workitem 工作项 工单 交接",
        "session_handoff" => "portable transfer 会话交接 会话移交 移交 交接",
        "session" => "jsonl 会话",
        "code" => "代码 源码",
        _ => "",
    }
}

fn aliases(name: &str) -> &'static str {
    match name {
        "code.search" => "搜索 查找 片段 实现",
        "code.task" => "origin rationale policy evidence lineage 任务 溯源 原因 证据",
        "code.context" => "navigation locate signature 导航 定位 文件 签名 句柄",
        "code.read" => "handle offset bytes 读取 句柄 分页 字节",
        "code.def" => "definition symbol declaration 定义 声明",
        "code.explain" => "callers callees 解释 干嘛 谁在调 调用了 谁调用 调用方 被调用方 调用链",
        "code.neighbors" => {
            "incoming outgoing dependencies imports adjacent hop 一跳 相邻 入向 出向 入边 出边 邻居 依赖 关系"
        }
        "code.impact" => "blast radius affected downstream break 牵连 受影响 影响 波及 范围",
        "code.commit" => "parent 单次提交 父提交 父级",
        "code.diff" => "compare branches refs tags 比较 分支 差异 对比 比对 标签",
        "code.snapshot" => "complete whole 完整图 导出 全图 快照",
        "code.symbols" => "导出 符号",
        "code.edges" => "导出 关系 边",
        "code.health" => "coverage index unresolved 健康 覆盖率 未解析 索引",
        "code.capabilities" => "支持 语言 能力",
        "code.history" => "timeline evolve 追踪 以前 历史 演变 变迁",
        "memory.search" => "keyword phrase contain 包含 搜索 关键词 关键字",
        "memory.list" => "列出 列表",
        "memory.recall" => {
            "constraints decision rule conventions guidelines 遵循 规约 规范 召回 决策 约束 规矩 约定 修改前"
        }
        "memory.verify" => "integrity tampered tampering 篡改 校验 验证 完整性 哈希 证据",
        "memory.lifecycle" => "vitality stale drift health sweep 生命周期 过期 漂移 健康",
        "memory.lifecycle_sweep" => "review queue stale drifted 复查 待审 清扫 生命周期",
        "memory.explain" => {
            "provenance agent contribute author participants 谁写 编写者 作者 参与 解释 来源 来自 助手 贡献"
        }
        "memory.store" => "create save 新增 保存 提议 记住",
        "memory.update" => "edit revise typo correct 错别字 错字 纠正 修改 更新 正文 保留",
        "memory.supersede" => "replace 换成 替换 取代 替代 作废",
        "memory.anchored" => "locus reverse lookup 位点 锚定 反向",
        "knowledge.build" => "构建 提取 建图",
        "knowledge.query" => {
            "search pending candidate concept awaiting 概念 未审 没审 术语 查询 节点 候选 待审"
        }
        "knowledge.inspect" => {
            "provenance audit origin originated distilled derived extracted 提炼 出处 来源 审核 审核记录 溯源 详情 审核轨迹"
        }
        "knowledge.expand" => "adjacent surrounding direct 周围 相邻 展开 扩展 关系",
        "knowledge.recall" => "grounding 召回 上下文 路径 缺口",
        "checkpoint.list" => "列出 列表",
        "checkpoint.show" => "查看 详情",
        "checkpoint.for_commit" => "sha hash revision 提交 版本号 哈希 关联",
        "checkpoint.for_pr" => "pull request 拉取请求 合并请求 关联",
        "checkpoint.for_symbol" => "symbol stable_id 符号 关联",
        "graph.backfill" => "rebuild project sync refill 重建 投影 回填",
        "graph.traverse" => "walk hop neighbors cross repo 遍历 多跳 邻居 跨项目",
        "graph.anchored" => "locus reverse lookup 位点 锚定 反向",
        "patterns.distill" => "pattern recurring checkpoint 提炼 模式 重复 检查点",
        "patterns.list" => "candidate pending distilled 候选 待审 模式",
        "checkpoint.record" => "create log 记录 新建",
        "checkpoint.correlate" => "correlation 匹配 关联",
        "checkpoint.export" => "packet 导出 证据包",
        "handoff.prepare" => "create freeze 准备 冻结",
        "handoff.get" => "status version stage progress 进展 哪一步 状态 版本 详情 查询",
        "handoff.list" => "列出 列表",
        "handoff.context" => "cursor 上下文 章节 分页 翻页 游标 读取",
        "handoff.accept" => "claim assign grab 接受 接手 领取 认领 租约",
        "handoff.cancel" => "取消 撤销",
        "handoff.reject" => "decline 拒绝",
        "handoff.refresh" => "刷新 重建",
        "handoff.complete" => "finish close 完成 结果 关闭 关掉",
        "handoff.renew" => "extend alive prolong 续一下 续期 租期 续租 延长 租约 续延",
        "handoff.recover" => "expired 过期 失效 恢复 回收 租约",
        "session_handoff.create" => "generate summary todo todos 创建 生成 摘要 待办",
        "session_handoff.list" => "列出 列表",
        "session_handoff.get" => "idempotency key show read lookup 读取 查看 幂等键 详情 调出",
        "session_handoff.accept" => "successor 接受 接手",
        "session_handoff.consume" => "消费 已使用",
        "session_handoff.cancel" => "取消 撤销",
        "session_handoff.export" => "导出 信封",
        "session_handoff.import" => "导入 信封",
        "session_handoff.pull" => "fetch 拉取 远端 共享 信封",
        "session_handoff.resume" => {
            "drift restore resume 接着做 本地变化 恢复 继续 接续 工作区 工作目录 漂移"
        }
        "session.convert" => "转换 格式",
        "session.continue" => "checkout worktree 继续 工作树",
        _ => "",
    }
}

// Only explicit sequencing separates steps. Conjunctions like "callers and
// callees" describe a single operation. Retain earlier objects as a fallback.
fn before_exclusions(clean: &str) -> &str {
    [" do not ", " don't ", "，不要", "，别", "，无需"]
        .iter()
        .filter_map(|sep| clean.split_once(sep).map(|(head, _)| head))
        .min_by_key(|head| head.len())
        .unwrap_or(clean)
}

fn split_steps(query: &str) -> Option<(&str, &str)> {
    [
        " then ",
        " now ",
        "然后",
        "接着",
        "随后",
        "之后再",
        "后再",
        "，再",
        ",再",
    ]
    .iter()
    .filter_map(|sep| {
        let (head, tail) = query.rsplit_once(sep)?;
        // 接着做 describes resuming the same task, not a new action.
        let (head, tail) = (head.trim(), tail.trim());
        (!head.is_empty() && !tail.is_empty() && (*sep != "接着" || !tail.starts_with('做')))
            .then_some((head, tail))
    })
    .min_by_key(|(_, tail)| tail.len())
    // Returning a handle describes the output of navigation.
    .filter(|(_, tail)| {
        !((tail.starts_with("return ") || tail.starts_with("返回"))
            && (tail.contains("handle") || tail.contains("句柄")))
    })
}

// Numeric MCP arguments often touch Chinese prose with no whitespace.
// Keep the surrounding text only at a known argument boundary. For opaque
// values keep the old whitespace boundary, even if they start with digits.
fn without_assignments(query: &str) -> String {
    let mut parts = Vec::new();
    for token in query.split_whitespace() {
        let Some((left, right)) = token.split_once('=') else {
            parts.push(token);
            continue;
        };
        let prefix = left.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if prefix.len() == left.len() {
            continue;
        }
        if !prefix.is_empty() && !prefix.is_ascii() {
            parts.push(prefix);
        }
        let key = &left[prefix.len()..];
        if !matches!(key, "expected_version" | "limit" | "offset" | "number") {
            continue;
        }
        let suffix = right.trim_start_matches(|c: char| c.is_ascii_digit());
        if suffix.len() < right.len()
            && suffix.starts_with(|c: char| !c.is_ascii())
            && !suffix.contains('=')
        {
            parts.push(suffix);
        }
    }
    parts.join(" ")
}

struct Intent<'a> {
    step: &'a str,
    terms: BTreeSet<&'a str>,
}

impl<'a> Intent<'a> {
    fn parse(query: &'a str, phrases: &'a [String]) -> Self {
        let mut terms: BTreeSet<_> = query
            // Treat snake_case identifiers as arguments. Splitting parse_index
            // into action words would boost code.health on symbol queries.
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|term| !term.contains('_') || *term == "session_handoff")
            .flat_map(words)
            .collect();
        // A call graph describes source relations, distinct from the project graph.
        if terms.contains("call") && terms.contains("graph") || query.contains("调用图") {
            terms.insert("code");
            terms.insert("callers");
        }
        if !query.is_ascii() {
            terms.extend(
                phrases
                    .iter()
                    .filter(|p| query.contains(p.as_str()))
                    .map(String::as_str),
            );
        }
        // Phrasal lookup verbs are not Git pull requests or transfers.
        if query.contains("pull up") && !terms.contains("request") {
            terms.remove("pull");
            terms.insert("lookup");
        }
        if (terms.contains("session")
            && (query.contains("pick up")
                || query.contains("picking up")
                || query.contains("left for")))
            || (query.contains("pick up") && query.contains("left off"))
        {
            terms.insert("session");
            terms.insert("resume");
            terms.insert("handoff");
        }
        if terms.contains("handed") && (terms.contains("over") || terms.contains("off")) {
            terms.insert("handoff");
        }
        if terms.contains("会话") {
            if ["留给", "传递", "传输"].iter().any(|w| query.contains(w)) {
                terms.insert("交接");
            }
            if query.contains("打开") && (terms.contains("交接") || terms.contains("移交")) {
                terms.insert("读取");
            }
        }
        // Some clients ask for the artifact without naming its namespace.
        // Require paired cues so a bare "graph" or "import" stays ambiguous.
        if terms.contains("signature") && (terms.contains("file") || terms.contains("handle")) {
            terms.insert("code");
            terms.insert("locate");
        }
        if terms.contains("邻居") && terms.contains("导入") {
            terms.insert("imports");
        }
        if terms.contains("ndjson") && (terms.contains("graph") || query.contains('图')) {
            terms.insert("code");
        }
        if terms.contains("calls") && (terms.contains("who") || terms.contains("what")) {
            terms.insert("callers");
        }
        if (terms.contains("upstream") && (terms.contains("depth") || terms.contains("impact")))
            || (query.contains("上游") && (query.contains("层") || query.contains("影响")))
        {
            terms.extend(["code", "impact", "blast"]);
        }
        if terms.contains("checkpoint")
            && terms.contains("recent")
            && !reads::matches_fields("checkpoint.show", query, &terms)
        {
            terms.insert("list");
            // "Show recent checkpoints" asks for a collection, not a single ID.
            if query.contains("checkpoints") {
                terms.remove("show");
            }
        }
        if (terms.contains("domain") || terms.contains("knowledge")) && terms.contains("contain") {
            terms.insert("search");
        }
        if (terms.contains("知识") || terms.contains("领域"))
            && (query.contains("查找") || query.contains("找出"))
        {
            terms.insert("查询");
        }
        if query.split_whitespace().any(|w| w == "where")
            && terms.contains("come")
            && query.contains("from")
        {
            terms.insert("origin");
        }
        if query.contains("未经审核") || query.contains("未审核") {
            terms.insert("pending");
        }
        if query.contains("关联") && query.contains("会话") && query.contains("提交") {
            terms.extend(["checkpoint", "correlation"]);
        }
        if terms.contains("commit") && terms.contains("parent")
            || query.contains("父级") && query.contains("提交")
        {
            terms.insert("code");
            terms.insert("parent");
        }
        if terms.contains("work") && terms.contains("item") {
            terms.insert("workitem");
        }
        // A temporal adverb can refer to a previous lookup, not a code change.
        if (terms.contains("before") && terms.contains("look") && terms.contains("like"))
            || (["earlier", "previous", "older"]
                .iter()
                .any(|t| terms.contains(t))
                && ["version", "revision", "implementation"]
                    .iter()
                    .any(|t| terms.contains(t)))
        {
            terms.insert("history");
        }
        if (terms.contains("when") && terms.contains("change")) || query.contains("over time") {
            terms.insert("history");
        }
        Self { step: query, terms }
    }

    fn any(&self, terms: &[&str]) -> bool {
        terms.iter().any(|t| self.terms.contains(t))
    }

    // Source and decision can describe attributes of a previously selected
    // result. Explicit objects, including code handles, still change scope.
    fn scope(&self, inherited: Option<&str>) -> Option<&'static str> {
        if self.any(&["跨域"]) || self.any(&["cross"]) && self.any(&["domain"]) {
            Some("graph.")
        } else if self.any(&["patterns"])
            || (self.any(&["distill", "distillation"])
                && self.any(&[
                    "pattern",
                    "patterns",
                    "checkpoint",
                    "candidate",
                    "candidates",
                ]))
            || (self.any(&["提炼"]) && self.any(&["模式", "候选", "检查点"]))
        {
            Some("patterns.")
        } else if self.any(&["checkpoint", "检查点"]) {
            Some("checkpoint.")
        } else if self.any(&["workitem", "工作项", "工单"]) {
            Some("handoff.")
        } else if self.any(&["session", "会话"])
            && self.any(&["handoff", "transfer", "移交", "交接"])
        {
            Some("session_handoff.")
        } else if self.any(&["knowledge", "domain", "领域", "知识"]) {
            Some("knowledge.")
        } else if (self.any(&["证据", "evidence"])
            && self.any(&["hash", "hashes", "哈希", "integrity"]))
            || self.any(&["memory", "记忆", "规约", "规则", "规矩", "约定", "rule"])
            || (inherited != Some("knowledge.") && self.any(&["decision", "决策"]))
        {
            Some("memory.")
        } else if self.any(&[
            "code",
            "代码",
            "源码",
            "function",
            "method",
            "函数",
            "方法",
            "符号",
            "父提交",
            "imports",
            "incoming",
            "outgoing",
            "入向",
            "出向",
        ]) || (self.any(&["source"])
            && (inherited.is_none() || self.any(&["handle", "snippet", "bytes", "search"])))
        {
            Some("code.")
        } else {
            None
        }
    }

    // A generic lookup needs an object or a reference to the previous result.
    // A bare "show" in an unrelated request must not inherit a namespace.
    fn detail_request(&self) -> bool {
        let step = self.step;
        let lookup = step.split_whitespace().next().is_some_and(|verb| {
            matches!(
                verb,
                "inspect" | "show" | "view" | "get" | "display" | "open" | "read"
            )
        }) || ["查看", "检查", "查询", "读取", "打开", "看"]
            .iter()
            .any(|v| step.starts_with(v));
        lookup
            && (self.any(&[
                "its", "one", "details", "matching", "that", "详情", "来源", "出处",
            ]) || (self.any(&["changed", "modified"]) && self.any(&["file"]))
                || self.any(&[
                    "handoff",
                    "workitem",
                    "checkpoint",
                    "node",
                    "交接",
                    "工单",
                    "检查点",
                ])
                || matches!(
                    step.trim_end_matches(['.', '?'])
                        .split_whitespace()
                        .next_back(),
                    Some("first" | "last" | "latest" | "newest")
                )
                || step
                    .split_ascii_whitespace()
                    .any(|w| w.trim_end_matches(['.', '?']) == "it")
                || ["它", "这条", "一条", "一项", "那项", "该"]
                    .iter()
                    .any(|s| step.contains(s)))
    }

    fn read_request(&self) -> bool {
        let first = self
            .step
            .trim_start_matches("please ")
            .split_whitespace()
            .next();
        matches!(
            first,
            Some(
                "which"
                    | "what"
                    | "who"
                    | "where"
                    | "whose"
                    | "list"
                    | "find"
                    | "retrieve"
                    | "read"
                    | "lookup"
                    | "inspect"
                    | "show"
                    | "display"
                    | "view"
                    | "get"
                    | "query"
                    | "search"
            )
        ) || self.any(&["lookup", "列出"])
            || (first == Some("fetch") && !self.any(&["shared", "remote", "origin", "handoff"]))
            || [
                "查看", "查询", "读取", "列出", "查找", "搜索", "展示", "获取", "取出",
            ]
            .iter()
            .any(|word| self.step.trim_start_matches('请').starts_with(word))
            || (!self.any(&["resume", "接着做", "接续", "继续"])
                && ["哪些", "哪个", "什么", "谁", "哪段"]
                    .iter()
                    .any(|word| self.step.contains(word)))
    }

    fn unsupported(&self, action: &str) -> bool {
        // Distinguish external writes from local lookups of Git evidence.
        let git_object = self.any(&["pr", "branch", "repository"])
            || self.any(&["pull"]) && self.any(&["request"])
            || ["分支", "拉取请求", "合并请求"]
                .iter()
                .any(|w| action.contains(w));
        if git_object {
            // "Create a checkpoint for PR 7" is a local operation. "Open PR"
            // can also be an adjective in "find checkpoints for open PRs".
            let local = self.any(&["checkpoint", "检查点"]);
            let mutation = self.any(&["merge", "close"])
                || action.contains("合一下")
                || action
                    .replace("合并请求", "")
                    .replace("已合并", "")
                    .contains("合并");
            let create = self.any(&["open", "create"])
                || (self.any(&["new"]) && action.contains("spin up"))
                || (self.any(&["pr"]) && ["提个", "提一个"].iter().any(|w| action.contains(w)))
                || ["创建", "新建", "发起", "开个", "开一个"]
                    .iter()
                    .any(|w| action.contains(w));
            let external_first = action.split_once("checkpoint").is_some_and(|(before, _)| {
                let words: Vec<_> = before.split_whitespace().collect();
                words.iter().any(|w| matches!(*w, "open" | "create"))
                    && words
                        .iter()
                        .any(|w| matches!(*w, "pr" | "request" | "branch" | "repository"))
            });
            let external_after = action.split_once("检查点").is_some_and(|(_, tail)| {
                ["创建", "新建", "发起"]
                    .iter()
                    .any(|verb| tail.contains(verb))
            });
            if mutation || (create && (!local || external_first || external_after)) {
                return true;
            }
        }
        self.any(&[
            "approve", "revoke", "delete", "erase", "remove", "scan", "push", "deploy", "rename",
            "send", "upload", "wipe", "purge",
        ]) || (self.any(&["browser"]) && self.any(&["open", "download"]))
            || (self.any(&["email"]) && self.any(&["remind", "shoot", "compose"]))
            || (self.any(&["ftp"]) && (action.contains("丢") || action.contains("传到")))
            || (self.any(&["sync", "synchronize"]) && self.any(&["remote", "cloud", "drive"]))
            || (self.any(&["slack", "teams"]) && action.contains("转到"))
            || (action.contains("远端") && action.contains('推'))
            || (action.contains("邮件") && action.contains('发'))
            || (!action.contains("已批准") && action.contains("批准"))
            || [
                "删除",
                "删掉",
                "清除",
                "清空",
                "扫描",
                "撤销记忆",
                "推送",
                "部署",
                "重命名",
                "发送",
                "上传",
                "同步到",
                "改名",
                "改个名",
            ]
            .iter()
            .any(|s| action.contains(s))
    }
}

impl Index {
    pub fn new(tools: Vec<Tool>) -> Self {
        let mut names = Vec::new();
        let mut paths = HashMap::new();
        let mut example_terms = HashMap::<String, Vec<usize>>::new();
        let mut parameters = HashMap::<String, Vec<usize>>::new();
        let mut docs = Vec::new();
        let mut frequency = HashMap::new();
        for tool in tools.into_iter().filter(|t| t.name != "tool.search") {
            if let Some(path) = reads::required_by(&tool) {
                paths.insert(tool.name.to_string(), path);
            }
            let name = tool.name.into_owned();
            let (namespace, action) = name.split_once('.').unwrap_or(("", &name));
            let description = tool
                .description
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            // Argument names are weak signals for reads within a known scope.
            // Never index client values or let a parameter introduce a write.
            if rankable_read(&name)
                && let Some(props) = tool
                    .input_schema
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
            {
                for key in props
                    .keys()
                    .filter(|k| !matches!(k.as_str(), "limit" | "offset" | "id" | "query" | "task"))
                {
                    parameters.entry(key.clone()).or_default().push(names.len());
                }
            }
            let mut counts = HashMap::new();
            // for_commit and for_pr name lookup objects, not commands.
            for (field, weight, operation) in [
                (namespace, 3.0, false),
                (action, 3.0, !action.starts_with("for_")),
                (aliases(&name), 2.6, true),
                (family(namespace), 1.8, false),
                (&description, 1.0, false),
            ] {
                for word in words(field) {
                    let entry = counts.entry(word.to_owned()).or_insert((0, 0.0_f64, false));
                    entry.0 += 1;
                    entry.1 = entry.1.max(weight);
                    entry.2 |= operation;
                }
            }
            for word in counts.keys() {
                *frequency.entry(word.clone()).or_insert(0) += 1;
            }
            // Examples provide weak evidence within a known scope. Keeping
            // them out of postings prevents generic prose from creating intent.
            let task = super::examples::task(&name).to_ascii_lowercase();
            for term in example_terms_for(&task) {
                example_terms.entry(term).or_default().push(names.len());
            }
            names.push(name);
            docs.push(counts);
        }
        // Precompute BM25 contributions once. No schemas or user queries are cached.
        let n = docs.len() as f64;
        let length =
            |d: &HashMap<String, (u32, f64, bool)>| d.values().map(|v| v.0).sum::<u32>() as f64;
        let avg = docs.iter().map(length).sum::<f64>() / n.max(1.);
        let mut postings = HashMap::<String, Vec<_>>::new();
        for (id, doc) in docs.into_iter().enumerate() {
            let norm = 1.2 * (0.25 + 0.75 * length(&doc) / avg.max(1.));
            for (word, (count, weight, operation)) in doc {
                let idf = ((n + 1.) / (frequency[&word] as f64 + 0.5)).ln();
                let tf = count as f64;
                let score = weight * idf * tf * 2.2 / (tf + norm);
                postings.entry(word).or_default().push(Posting {
                    tool: id,
                    weight: score,
                    operation,
                });
            }
        }
        let mut phrases: Vec<_> = postings.keys().filter(|s| !s.is_ascii()).cloned().collect();
        // Keep source intent recognizable even when code routes are disabled.
        for marker in [
            "代码",
            "源码",
            "函数",
            "方法",
            "符号",
            "父提交",
            "入向",
            "出向",
        ] {
            if !postings.contains_key(marker) {
                phrases.push(marker.to_owned());
            }
        }
        paths.retain(|_, path| names.iter().any(|name| name == path.provider));
        Self {
            paths,
            names,
            postings,
            phrases,
            hybrid: None,
            example_terms,
            parameters,
        }
    }

    pub fn hybrid(tools: Vec<Tool>, port: u16, rrf: bool) -> Self {
        let hybrid = super::hybrid::Hybrid::new(port, &tools, rrf);
        Self {
            hybrid: Some(hybrid),
            ..Self::new(tools)
        }
    }

    pub fn preload(&self, query: &str) -> Vec<&str> {
        let mut names = self.resolve(query, true).names;
        names.truncate(SHORTLIST);
        names
    }

    // Plan bounded reads for clients that cannot refresh their tool catalog.
    // Only schema-checked providers can bring in an implicit detail read.
    pub fn plan(&self, query: &str) -> Vec<&str> {
        let lower = query.to_ascii_lowercase();
        let task = before_exclusions(&lower);
        let intent = Intent::parse(task, &self.phrases);
        let fallback = self.preload(query);
        // A storage noun can occur inside a read request. Keep the write
        // guard for standalone verbs, including those in a later clause.
        let store_action = task.match_indices("存储").any(|(offset, word)| {
            let tail = &task[offset + word.len()..];
            !tail.starts_with(['桶', '库', '层', '器'])
        });
        if store_action
            || intent.unsupported(task)
            || intent.any(&[
                "create", "generate", "record", "accept", "consume", "resume", "reject", "cancel",
                "renew", "refresh", "export", "import", "prepare", "complete", "store", "update",
                "build", "pull", "push",
            ])
            || [
                "创建",
                "记录一",
                "生成",
                "接手",
                "接续",
                "拒绝",
                "取消",
                "续租",
                "导出",
                "导入",
                "准备",
                "完成交接",
                "更新",
                "构建",
                "拉取",
            ]
            .iter()
            .any(|v| task.contains(v))
        {
            return fallback;
        }
        // Preserve exact names and allow a third explicitly requested read.
        let mut named = Vec::new();
        for token in task.split_whitespace() {
            let key = token.trim_matches(|c: char| !c.is_alphanumeric());
            if let Some(name) = self.names.iter().find(|n| n.as_str() == key) {
                if !rankable_read(name) {
                    return fallback;
                }
                if !named.contains(&name.as_str()) {
                    named.push(name.as_str());
                }
            }
        }
        if named.len() == SHORTLIST && split_steps(task).is_some() {
            return named;
        }
        if !named.is_empty() || (task.ends_with('.') && !task.contains(' ') && task.is_ascii()) {
            return fallback;
        }
        let check = intent.any(&["checkpoint", "检查点"]);
        let work = intent.any(&["workitem", "工单", "工作项"]);
        let session = task.contains("session handoff")
            || task.contains("session transfer")
            || task.contains("会话交接")
            || task.contains("会话移交");
        let knowledge = intent.any(&["knowledge", "知识", "领域"]);
        let memory = intent.any(&["memory", "记忆"])
            && (!knowledge || task.contains("project memory") || task.contains("项目记忆"));
        let authorship = intent.any(&[
            "agent",
            "author",
            "authors",
            "authored",
            "wrote",
            "contribute",
        ]) || ["作者", "代理", "贡献者", "谁写"]
            .iter()
            .any(|term| task.contains(term));
        let mut scopes = Vec::new();
        for (present, provider) in [
            (check, "checkpoint.list"),
            (work, "handoff.list"),
            (session, "session_handoff.list"),
            (knowledge, "knowledge.query"),
            (memory, "memory.list"),
        ] {
            if present && self.names.iter().any(|n| n == provider) {
                scopes.push(provider);
            }
        }
        if scopes.is_empty()
            || !(intent.read_request()
                || task.contains('?')
                || task.contains('？')
                || task.contains("核对")
                || task.contains("查")
                || task.trim_start_matches("please ").starts_with("look up ")
                || task.starts_with("i need ")
                || intent.any(&["latest", "recent", "newest", "current", "最近", "最新"]))
        {
            return fallback;
        }
        let mut plan = Vec::new();
        let mut details = Vec::new();
        for provider in scopes {
            let Some(path) = reads::from_provider(provider) else {
                continue;
            };
            let mut consumer = path.consumers[0];
            if provider == "handoff.list" && intent.any(&["context", "上下文", "cursor", "游标"])
            {
                consumer = "handoff.context";
            }
            // A requested key in the output is not necessarily an input.
            if !path.available(task)
                || (provider == "session_handoff.list"
                    && (intent.any(&["latest", "recent", "newest"])
                        || task.contains("最近")
                        || task.contains("最新"))
                    && !task.contains("id="))
            {
                plan.push(provider);
            }
            if self
                .paths
                .get(consumer)
                .is_some_and(|p| p.provider == provider)
            {
                details.push(consumer);
            }
        }
        // Prefer details whose fields are absent from the summary when
        // several scopes compete for the final schema slot.
        details.sort_by_key(|name| {
            let missing = match *name {
                // The provider already gives knowledge sources and aliases.
                // Contributors are only returned by the memory detail read.
                "memory.explain" => authorship,
                "checkpoint.show" => {
                    intent.any(&["audit", "author", "file", "path", "session"])
                        || ["作者", "代理", "路径", "变更文件", "来源会话"]
                            .iter()
                            .any(|v| task.contains(v))
                }
                "handoff.get" => {
                    intent.any(&["acceptance", "goal", "criteria", "title"])
                        || ["验收", "目标", "标题"].iter().any(|v| task.contains(v))
                }
                _ => false,
            };
            (!missing, !reads::matches_fields(name, task, &intent.terms))
        });
        // Source vocabulary can recover lexical misses across languages.
        // Author lookups need the final slot for the link to the memory.
        if knowledge && !memory && self.names.iter().any(|n| n == "memory.list") && !authorship {
            details.push("memory.list");
        }
        // A node's memory_id can lead to authorship even if the query result
        // needs inspection first. Keep unrelated namespaces separate.
        if knowledge && authorship && self.paths.contains_key("memory.explain") {
            details.push("memory.explain");
        }
        for name in details
            .into_iter()
            .chain(fallback.into_iter().filter(|n| rankable_read(n)))
        {
            if !plan.contains(&name) {
                plan.push(name);
            }
        }
        plan.truncate(SHORTLIST);
        plan
    }

    pub fn search(&self, query: &str) -> Matches<'_> {
        self.resolve(query, false)
    }

    fn resolve(&self, query: &str, preload: bool) -> Matches<'_> {
        let lower = query.to_ascii_lowercase();
        let query = lower.as_str();
        // Keep namespace browsing alphabetical and independent of ranking.
        if query.contains('.')
            && query
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
        {
            let exact = self.names.iter().any(|name| name == query);
            let names = self
                .names
                .iter()
                .map(String::as_str)
                .filter(|name| {
                    if exact {
                        *name == query
                    } else {
                        name.starts_with(query)
                    }
                })
                .collect();
            return Matches {
                names,
                page_size: PREFIX_PAGE,
            };
        }
        // Omit argument values and trailing exclusions before interpreting intent.
        let clean = without_assignments(query);
        let query = before_exclusions(&clean);
        let Some((head, step)) = split_steps(query) else {
            let intent = Intent::parse(query, &self.phrases);
            let mut matches = self.rank_step(intent, None, None, true);
            // Resolve an implicit prerequisite only for natural language. A
            // literal tool reference is always an exact schema lookup.
            if let Some(&target) = matches.names.first()
                && let Some(path) = self.paths.get(target)
                && matches.names.len() <= SHORTLIST
                && !query.contains(target)
                && !path.available(before_exclusions(&lower))
            {
                matches.names.retain(|name| *name != path.provider);
                matches.names.insert(1, path.provider);
            }
            return matches;
        };
        // Only the immediately preceding action supplies a referent. Never
        // recursively search a chain of instructions or preload a prior write.
        let previous = split_steps(head).map_or(head, |(_, last)| last);
        let context = Intent::parse(previous, &self.phrases);
        let inherited = context.scope(None);
        let prior = self
            .rank_step(context, None, None, false)
            .names
            .first()
            .copied()
            .filter(|n| rankable_read(n));
        let mut matches =
            self.rank_step(Intent::parse(step, &self.phrases), inherited, prior, true);
        if preload
            && let Some(prior) = prior
            && matches
                .names
                .first()
                .is_some_and(|name| rankable_read(name) && *name != prior)
        {
            matches.names.retain(|n| *n != prior);
            matches.names.insert(1, prior);
        }
        matches
    }

    fn exact(&self, name: &str) -> Matches<'_> {
        Matches {
            names: self
                .names
                .iter()
                .find(|s| s.as_str() == name)
                .map(String::as_str)
                .into_iter()
                .collect(),
            page_size: SHORTLIST,
        }
    }

    fn rank_step(
        &self,
        intent: Intent<'_>,
        inherited: Option<&str>,
        prior: Option<&str>,
        allow_hybrid: bool,
    ) -> Matches<'_> {
        let step = intent.step;
        for part in step.split_whitespace() {
            let name = part.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if let Some((ns, _)) = name.split_once('.')
                && (ns == "tool" || !family(ns).is_empty())
            {
                return self.exact(name);
            }
        }
        if intent.unsupported(step) {
            return Matches {
                names: Vec::new(),
                page_size: SHORTLIST,
            };
        }
        let explicit = intent.scope(inherited);
        let scope = explicit.or(inherited);
        if let Some(previous) = prior
            && let Some(&detail) = super::guidance::read_successors(previous).first()
            && matches!(
                detail.split_once('.'),
                Some((_, "show" | "inspect" | "get"))
            )
            && explicit.is_none_or(|s| detail.starts_with(s))
            && intent.detail_request()
        {
            return self.exact(detail);
        }
        // Generic verbs without an indexed object match unrelated requests.
        // Keep bare operations searchable for clients exploring by verb.
        let generic = |w: &str| {
            matches!(
                w,
                "show"
                    | "get"
                    | "find"
                    | "search"
                    | "read"
                    | "list"
                    | "query"
                    | "查看"
                    | "查找"
                    | "追踪"
                    | "读取"
                    | "列出"
                    | "搜索"
                    | "查询"
            )
        };
        let weak = explicit.is_none()
            && !generic(step)
            && !intent
                .terms
                .iter()
                .any(|&w| !generic(w) && self.postings.contains_key(w));
        if weak {
            return Matches {
                names: vec![],
                page_size: SHORTLIST,
            };
        }
        let read_only = intent.read_request() && !generic(step);
        // Specific requested outputs outrank incidental mentions in prose.
        if read_only
            && let Some(scope) = scope
            && (!intent.any(&["list", "列出", "列表"])
                || intent.any(&["file", "path"])
                || self
                    .paths
                    .iter()
                    .any(|(name, path)| name.starts_with(scope) && path.available(step)))
            && let Some(name) = self.names.iter().find(|name| {
                name.starts_with(scope) && reads::matches_fields(name, step, &intent.terms)
            })
        {
            return self.exact(name);
        }
        let terms = &intent.terms;
        // For an object without an action, show inspection before mutation.
        // Both kinds of handoff must be discoverable from a bare "handoff".
        let browse = terms.iter().all(|w| {
            const OBJECTS: &[&str] = &[
                "handoff",
                "session",
                "workitem",
                "work",
                "item",
                "memory",
                "code",
                "knowledge",
                "domain",
                "checkpoint",
                "交接",
                "会话交接",
                "会话",
                "工作项",
                "工单",
                "记忆",
                "代码",
                "领域",
                "知识",
                "检查点",
            ];
            OBJECTS.contains(w)
                || (matches!(scope, Some("handoff." | "session_handoff."))
                    && matches!(*w, "record" | "records" | "记录"))
        });
        // As in Worker ToolSearch, prefer operation matches over incidental
        // mentions in prose. A preceding step still provides object context.
        let mut scores = vec![(0u32, 0.); self.names.len()];
        for &term in terms {
            if let Some(entries) = self.postings.get(term) {
                for entry in entries {
                    let (hits, score) = &mut scores[entry.tool];
                    if entry.operation {
                        *hits += 1;
                    }
                    *score += entry.weight;
                }
            }
        }
        if !browse && let Some(scope) = scope {
            for key in step
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|k| !k.is_empty())
                .collect::<BTreeSet<_>>()
            {
                if let Some(ids) = self.parameters.get(key) {
                    for &id in ids {
                        if self.names[id].starts_with(scope) && scores[id].1 > 0. {
                            scores[id].1 += 2.0 / ids.len() as f64;
                        }
                    }
                }
            }
            for term in example_terms_for(step) {
                if let Some(ids) = self.example_terms.get(&term) {
                    for &id in ids {
                        if self.names[id].starts_with(scope) {
                            scores[id].1 += 1.5 / ids.len() as f64;
                        }
                    }
                }
            }
        }
        let mut ranked: Vec<_> = self
            .names
            .iter()
            .zip(scores)
            .filter(|(name, (_, score))| {
                *score > 0.
                    && scope.is_none_or(|s| name.starts_with(s))
                    && (!read_only || rankable_read(name))
            })
            .collect();
        ranked.sort_by(|(a, (hits_a, score_a)), (b, (hits_b, score_b))| {
            hits_b
                .cmp(hits_a)
                .then(score_b.total_cmp(score_a))
                .then(a.cmp(b))
        });
        // Avoid filling the page with weak matches on a shared noun.
        if let Some(&(_, (hits, best))) = ranked.first() {
            ranked.retain(|(_, (count, score))| (hits == 0 || *count > 0) && *score >= best * 0.4);
        }
        // For paginated results only reorder the first page. A timeout on a
        // later page must never change membership across an offset.
        // Context extraction is lexical only. At most the final action may
        // need a semantic lookup, even for a multi-step request.
        if allow_hybrid
            && !browse
            && let Some(hybrid) = &self.hybrid
            && ranked.iter().take(SHORTLIST).all(|(n, _)| rankable_read(n))
            && !confident(&ranked)
            && (!ranked.is_empty()
                || scope.is_some_and(|s| self.names.iter().any(|n| n.starts_with(s))))
            && let Some(dense) = tokio::task::block_in_place(|| hybrid.scores(step))
        {
            let (hits, best) = ranked.first().map(|r| r.1).unwrap_or_default();
            // Without an operation match a confident in-scope vector can recover
            // a synonym missed by the sparse index. Never widen an unscoped query.
            let paged = ranked.len() > SHORTLIST;
            if !paged
                && hits == 0
                && let Some(scope) = scope
            {
                for name in &self.names {
                    if name.starts_with(scope)
                        && rankable_read(name)
                        && dense[name.as_str()] >= 0.55
                        && !ranked.iter().any(|(n, _)| *n == name)
                    {
                        ranked.push((name, (0, 0.)));
                    }
                }
            }
            let end = if paged { SHORTLIST } else { ranked.len() };
            if hybrid.rrf {
                // Keep operation hits primary. Missing sparse hits contribute
                // nothing. Equal cosine scores share a rank.
                let mut similarities: Vec<_> = ranked[..end]
                    .iter()
                    .map(|(name, _)| dense[name.as_str()])
                    .collect();
                similarities.sort_by(|a, b| b.total_cmp(a));
                for (i, (name, (_, score))) in ranked[..end].iter_mut().enumerate() {
                    let d = similarities.partition_point(|s| *s > dense[name.as_str()]);
                    let reciprocal = |rank: usize| 1. / (60. + (rank + 1) as f64);
                    *score = reciprocal(d) + if *score > 0. { reciprocal(i) } else { 0. };
                }
            } else {
                for (name, (_, score)) in &mut ranked[..end] {
                    let lexical = *score / best.max(f64::EPSILON);
                    let cosine = dense[name.as_str()].max(0.);
                    *score = 0.45 * lexical + 0.55 * cosine;
                }
            }
            ranked[..end].sort_by(|(_, (ha, a)), (_, (hb, b))| hb.cmp(ha).then(b.total_cmp(a)));
            if !paged {
                ranked.truncate(SHORTLIST);
            }
        }
        if browse {
            ranked.sort_by_key(|(name, _)| match name.split_once('.').map(|p| p.1) {
                Some("get" | "show" | "recall" | "search" | "query") => 0,
                Some("list" | "context" | "read" | "inspect" | "for_pr" | "for_commit") => 1,
                _ => 2,
            });
        }
        Matches {
            names: ranked.into_iter().map(|(name, _)| name.as_str()).collect(),
            page_size: SHORTLIST,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::Server;

    fn index(code: bool) -> Index {
        let mut tools = Server::tool_router().list_all();
        tools.retain(|t| code || !t.name.starts_with("code."));
        Index::new(tools)
    }

    #[test]
    fn profile_plans_are_bounded_and_respect_the_router() {
        let idx = index(false);
        assert_eq!(
            idx.plan("knowledge.query then knowledge.inspect then memory.explain"),
            ["knowledge.query", "knowledge.inspect", "memory.explain"]
        );
        assert_eq!(
            idx.plan("Who is the author of the domain knowledge?"),
            ["knowledge.query", "knowledge.inspect", "memory.explain"]
        );
        assert_eq!(idx.plan("checkpoint.show"), ["checkpoint.show"]);
        assert_eq!(idx.plan("checkpoint."), idx.preload("checkpoint."));
        assert!(idx.plan("delete latest checkpoint").is_empty());
        let plan = idx.plan("Show the latest checkpoint and session handoff");
        assert!(plan.contains(&"checkpoint.list") && plan.contains(&"session_handoff.list"));
        assert!(plan.len() <= SHORTLIST);
        let mut tools = Server::tool_router().list_all();
        tools.retain(|t| t.name != "knowledge.inspect");
        let idx = Index::new(tools);
        assert!(
            !idx.plan("Who is the author of the domain knowledge?")
                .contains(&"knowledge.inspect")
        );
    }

    #[test]
    fn contributors_need_the_memory_detail_slot() {
        let idx = index(false);
        for query in [
            "Which project memory contributor wrote the policy and what does the domain knowledge say?",
            "请查领域知识中的存储层名称和项目记忆的贡献者",
        ] {
            assert_eq!(
                idx.plan(query),
                ["knowledge.query", "memory.list", "memory.explain"]
            );
        }
        assert!(
            idx.plan("Look up the aliases in domain knowledge")
                .contains(&"knowledge.query")
        );
        let write = "查询存储桶名称并存储项目记忆";
        assert_eq!(idx.plan(write), idx.preload(write));
        let mut tools = Server::tool_router().list_all();
        tools.retain(|t| t.name != "memory.explain");
        assert!(
            !Index::new(tools)
                .plan("Who wrote the project memory and domain knowledge?")
                .contains(&"memory.explain")
        );
    }

    #[test]
    fn requested_summary_fields_are_reads() {
        let idx = index(false);
        for query in [
            "Show the latest session handoff summary",
            "最近的会话交接摘要是什么？",
            "帮我核对最近的会话交接中的幂等键。",
            "Which idempotency key belongs to the newest session handoff?",
        ] {
            let plan = idx.plan(query);
            assert!(plan.contains(&"session_handoff.list"), "{plan:?}");
            assert!(plan.iter().all(|n| rankable_read(n)));
        }
        for query in [
            "Create a session handoff",
            "接手最近的会话交接",
            "checkpoint.list",
            "handoff.",
        ] {
            assert_eq!(idx.plan(query), idx.preload(query));
        }
    }

    #[test]
    fn schema_links_reject_mismatched_inputs_and_writes() {
        let router = Server::tool_router();
        let mut read = router.get("memory.explain").unwrap().clone();
        assert_eq!(reads::required_by(&read).unwrap().provider, "memory.list");
        std::sync::Arc::make_mut(&mut read.input_schema)
            .get_mut("properties")
            .unwrap()["id"]["type"] = serde_json::json!("string");
        assert!(reads::required_by(&read).is_none());
        let mut item = router.get("handoff.context").unwrap().clone();
        assert_eq!(reads::required_by(&item).unwrap().provider, "handoff.list");
        item.name = "handoff.cancel".into();
        assert!(reads::required_by(&item).is_none());
        item.name = "handoff.get".into();
        std::sync::Arc::make_mut(&mut item.input_schema).insert(
            "required".into(),
            serde_json::json!(["handoff_id", "token"]),
        );
        assert!(reads::required_by(&item).is_none());
    }

    #[test]
    fn implicit_paths_are_enabled_reads_with_matching_required_arguments() {
        let all = index(true);
        for path in reads::PATHS {
            assert!(rankable_read(path.provider));
            for &consumer in path.consumers {
                assert!(rankable_read(consumer));
                assert_eq!(all.paths[consumer].provider, path.provider);
            }
        }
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
            assert_eq!(all.preload(task), expected, "{task}");
        }
        let mut tools = Server::tool_router().list_all();
        tools.retain(|t| t.name != "checkpoint.list");
        assert_eq!(
            Index::new(tools).preload("show files from the latest checkpoint"),
            ["checkpoint.show"]
        );
    }

    #[test]
    fn complete_read_sets_and_unrelated_requests() {
        for index in [index(false), index(true)] {
            for row in [
                include_str!("../../eval/toolsearch/completeness.tsv"),
                include_str!("../../eval/toolsearch/completeness-blind.tsv"),
                include_str!("../../eval/toolsearch/completeness-mixed.tsv"),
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
                        assert!(names.is_empty(), "{row}: {names:?}");
                    } else {
                        assert!(
                            expected.split(',').all(|name| names.contains(&name)),
                            "{row}: {names:?}"
                        );
                        assert!(
                            names.iter().all(|name| rankable_read(name)),
                            "{row}: {names:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn preload_includes_both_read_steps_without_promoting_writes() {
        let index = index(true);
        for task in [
            "checkpoint.list then checkpoint.show",
            "checkpoint.list 然后 checkpoint.show",
        ] {
            assert_eq!(index.preload(task), ["checkpoint.show", "checkpoint.list"]);
            assert_eq!(index.search(task).names, ["checkpoint.show"]);
        }
        assert_eq!(
            index.preload("find the recent checkpoint then show its changed file"),
            ["checkpoint.show", "checkpoint.list"]
        );
        assert_eq!(
            index.preload("先查询领域知识然后查看来源"),
            ["knowledge.inspect", "knowledge.query"]
        );
        assert_eq!(
            index.preload("memory.store then memory.list"),
            ["memory.list"]
        );
        assert_eq!(
            index.preload("memory.list then memory.store"),
            ["memory.store"]
        );
    }

    #[test]
    fn preload_respects_exclusions_and_explicit_destinations() {
        let index = index(true);
        for task in [
            "checkpoint.list then show code.def",
            "list checkpoints then show the function definition",
            "list checkpoints then show approved domain knowledge",
            "list checkpoints then delete the latest one",
            "checkpoint.record then show its changed file",
        ] {
            let preload = index.preload(task);
            assert_eq!(preload.first(), index.search(task).names.first(), "{task}");
        }
        assert_eq!(
            index.preload("checkpoint.list do not save then show it"),
            ["checkpoint.list"]
        );
        assert!(
            index
                .preload("list checkpoints then delete the latest one")
                .is_empty()
        );
    }

    #[test]
    fn workflow_paraphrases_agree_on_the_final_read() {
        for index in [index(false), index(true)] {
            for row in include_str!("../../eval/toolsearch/workflow-intents.tsv")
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
                assert_eq!(index.preload(task), expected, "{task}");
                assert_eq!(index.search(task).names.first(), Some(&target), "{task}");
            }
        }
    }

    #[test]
    fn explicit_actions_take_precedence_over_implicit_details() {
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
            assert_eq!(idx.search(task).names.first(), Some(&target), "{task}");
            assert_eq!(idx.preload(task).first(), Some(&target), "{task}");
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
            assert!(idx.search(task).names.is_empty(), "{task}");
            assert!(idx.preload(task).is_empty(), "{task}");
        }
        let mut tools = Server::tool_router().list_all();
        tools.retain(|t| t.name != "checkpoint.show");
        let restricted = Index::new(tools);
        assert!(
            restricted
                .preload("list checkpoints then inspect it")
                .is_empty()
        );
    }

    #[test]
    fn enabled_router_is_the_catalog() {
        let all = index(true);
        for name in &all.names {
            let example = super::super::examples::task(name);
            assert!(
                example.contains(|c: char| c.is_ascii_alphabetic()) && !example.is_ascii(),
                "missing bilingual task for {name}"
            );
            assert!(!aliases(name).is_empty(), "missing aliases for {name}");
            assert_eq!(all.search(name).names, [name], "{name}");
        }
        let restricted = index(false);
        for query in [
            "code.",
            "code.def",
            "请调用 code.def",
            "代码搜索",
            "code search",
            "tool.search",
            "id=123 expected_version=4",
            "approve pending memory",
            "删除记忆",
            "what is the weather",
        ] {
            assert!(restricted.search(query).names.is_empty(), "{query}");
        }
        assert_eq!(restricted.search("handoff.").names.len(), 11);
        assert_eq!(
            restricted.search("列出已批准的记忆").names[0],
            "memory.list"
        );
    }

    #[test]
    fn inline_arguments_preserve_adjacent_intent() {
        let index = index(true);
        for (query, target) in [
            ("按expected_version=12取消工作项交接", "handoff.cancel"),
            ("用limit=10列出记忆", "memory.list"),
            ("查看工作项状态handoff_id=delete", "handoff.get"),
            ("read source by handle offset=32", "code.read"),
        ] {
            assert_eq!(index.search(query).names.first(), Some(&target), "{query}");
        }
        assert!(index.search("id=42 expected_version=3").names.is_empty());
        assert_eq!(
            without_assignments("list memories topic=42删除"),
            "list memories"
        );
        assert_eq!(
            without_assignments("按limit=8查找 topic=memory.store"),
            "按 查找"
        );
    }

    #[test]
    fn inspect_ambiguous_handoffs_and_keep_explicit_actions() {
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
            assert_eq!(idx.search(query).names.first(), Some(&target), "{query}");
        }
    }

    #[test]
    fn symbol_names_do_not_override_the_requested_operation() {
        let enabled = index(true);
        for (query, expected) in [
            ("解释函数 parse_index。", "code.explain"),
            ("查看函数 parse_index 的语义变更历史。", "code.history"),
            ("Explain function `delete_memory`", "code.explain"),
            ("code index coverage", "code.health"),
            ("session_handoff.get", "session_handoff.get"),
        ] {
            assert_eq!(
                enabled.search(query).names.first().copied(),
                Some(expected),
                "{query}"
            );
        }
    }

    #[test]
    fn distinguish_operations_from_context() {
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
            assert!(enabled.search(query).names.is_empty(), "{query}");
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
            assert_eq!(
                enabled.search(query).names.first(),
                Some(&expected),
                "{query}"
            );
        }
    }

    #[test]
    fn clear_operations_skip_vectors_even_with_multiple_matches() {
        let a = "memory.list".to_owned();
        let b = "memory.search".to_owned();
        let pair = |first, second| [(&a, first), (&b, second)];
        assert!(!confident(&[]));
        assert!(!confident(&pair((0, 6.), (0, 2.))));
        assert!(!confident(&pair((1, 4.), (1, 3.))));
        assert!(confident(&pair((1, 5.), (1, 3.))));
        assert!(confident(&pair((2, 4.), (1, 4.))));
    }

    #[test]
    fn frozen_discovery_regressions() {
        let default = index(false);
        let code = index(true);
        for line in [
            include_str!("../../eval/toolsearch/cases.tsv"),
            include_str!("../../eval/toolsearch/holdout.tsv"),
            include_str!("../../eval/toolsearch/challenge.tsv"),
            include_str!("../../eval/toolsearch/paraphrase.tsv"),
            include_str!("../../eval/toolsearch/unseen.tsv"),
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
                assert!(names.is_empty(), "{line}: {names:?}");
            } else {
                assert_eq!(names.first(), Some(&target), "{line}: {names:?}");
            }
        }
    }

    #[test]
    fn paraphrased_actions_stay_on_the_first_page() {
        let default = index(false);
        let code = index(true);
        for suite in [
            include_str!("../../eval/toolsearch/transfer.tsv"),
            include_str!("../../eval/toolsearch/fresh.tsv"),
            include_str!("../../eval/toolsearch/conversation.tsv"),
            include_str!("../../eval/toolsearch/generalization.tsv"),
            include_str!("../../eval/toolsearch/reworded.tsv"),
            include_str!("../../eval/toolsearch/unfamiliar.tsv"),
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
                    assert!(
                        names.iter().take(SHORTLIST).any(|&n| n == target),
                        "{row}: {names:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rank_by_object_and_action() {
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
            assert_eq!(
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
            assert_eq!(index.search(query).names.first(), Some(&target), "{query}");
        }
        for query in ["handoff", "交接"] {
            let names = index.search(query).names;
            assert!(names[..SHORTLIST].contains(&"handoff.get"));
            assert!(names[..SHORTLIST].contains(&"session_handoff.get"));
        }
    }
}
