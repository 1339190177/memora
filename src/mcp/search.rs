//! A connection-local search index over enabled tool metadata. The router remains
//! the only source of schemas and the only path to execution.
use rmcp::model::Tool;
use std::collections::{BTreeSet, HashMap};

pub(super) struct Index {
    names: Vec<String>,
    postings: HashMap<String, Vec<(usize, f64)>>,
    phrases: Vec<String>,
}

pub(super) const SHORTLIST: usize = 3;

pub(super) struct Matches<'a> {
    pub names: Vec<&'a str>,
    pub page_size: usize,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    const STOP: &[&str] = &[
        "is", "it", "in", "of", "by", "to", "and", "or", "with", "from", "an", "on", "at", "for",
        "the", "this", "which", "what", "where", "how", "are", "my", "please", "only", "id",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() > 1 && !STOP.contains(s))
        .map(|w| match w {
            "memories" => "memory",
            "checkpoints" => "checkpoint",
            "handoffs" => "handoff",
            "sessions" => "session",
            "commits" => "commit",
            "symbols" => "symbol",
            "definitions" | "defined" => "definition",
            _ => w,
        })
}

// Aliases stay off the wire. Shared object names distinguish overlapping actions.
fn family(namespace: &str) -> &'static str {
    match namespace {
        "memory" => "记忆 规则",
        "knowledge" => "domain 领域 知识 图谱",
        "checkpoint" => "检查点",
        "handoff" => "workitem 工作项 工单 交接",
        "session_handoff" => "portable 会话交接 会话移交 交接",
        "session" => "jsonl 会话",
        "code" => "代码 源码",
        _ => "",
    }
}

fn aliases(name: &str) -> &'static str {
    match name {
        "code.search" => "搜索 查找 片段 实现",
        "code.context" => "navigation locate 导航 定位 文件 签名 句柄",
        "code.read" => "handle offset 读取 句柄 分页",
        "code.def" => "definition symbol declaration 定义 声明",
        "code.explain" => "callers callees 解释 调用方 被调用方 调用链",
        "code.neighbors" => "incoming outgoing dependencies 邻居 依赖 关系",
        "code.impact" => "affected 影响 波及 范围",
        "code.commit" => "parent 单次提交 父提交",
        "code.diff" => "compare branches 比较 分支 差异 对比",
        "code.snapshot" => "complete 导出 全图 快照",
        "code.symbols" => "导出 符号",
        "code.edges" => "导出 关系 边",
        "code.health" => "coverage 健康 覆盖率 未解析 索引",
        "code.capabilities" => "支持 语言 能力",
        "code.history" => "历史 演变",
        "memory.search" => "keyword 搜索 关键词 关键字",
        "memory.list" => "列出 列表",
        "memory.recall" => "constraints 召回 决策 约束 修改前",
        "memory.verify" => "integrity 校验 验证 完整性 哈希",
        "memory.explain" => "provenance 解释 来源 来自 助手",
        "memory.store" => "create save 新增 保存 提议 记住",
        "memory.update" => "edit revise 修改 更新 正文 保留",
        "memory.supersede" => "replace 替换 取代",
        "knowledge.build" => "构建 提取 建图",
        "knowledge.query" => "search pending 查询 节点 候选 待审",
        "knowledge.inspect" => "provenance 来源 审核 溯源 详情",
        "knowledge.expand" => "展开 扩展 关系",
        "knowledge.recall" => "grounding 召回 上下文 路径 缺口",
        "checkpoint.list" => "列出 列表",
        "checkpoint.show" => "查看 详情",
        "checkpoint.for_commit" => "sha 提交 哈希 关联",
        "checkpoint.for_pr" => "pull request 拉取请求 合并请求 关联",
        "checkpoint.record" => "create 记录 新建",
        "checkpoint.correlate" => "correlation 匹配 关联",
        "checkpoint.export" => "packet 导出 证据包",
        "handoff.prepare" => "create 准备 冻结",
        "handoff.get" => "status version 状态 版本 详情 查询",
        "handoff.list" => "列出 列表",
        "handoff.context" => "cursor 上下文 章节 分页 游标 读取",
        "handoff.accept" => "claim 接受 接手 领取 租约",
        "handoff.cancel" => "取消 撤销",
        "handoff.reject" => "decline 拒绝",
        "handoff.refresh" => "刷新 重建",
        "handoff.complete" => "finish 完成 结果 关闭",
        "handoff.renew" => "extend 续期 续租 延长 租约",
        "handoff.recover" => "expired 过期 恢复 回收 租约",
        "session_handoff.create" => "创建 生成 摘要 待办",
        "session_handoff.list" => "列出 列表",
        "session_handoff.get" => "idempotency 读取 查看 幂等键 详情",
        "session_handoff.accept" => "successor 接受 接手",
        "session_handoff.consume" => "消费 已使用",
        "session_handoff.cancel" => "取消 撤销",
        "session_handoff.export" => "导出 信封",
        "session_handoff.import" => "导入 信封",
        "session_handoff.pull" => "拉取 远端 信封",
        "session_handoff.resume" => "恢复 继续 工作区 漂移",
        "session.convert" => "转换 格式",
        "session.continue" => "继续 工作树",
        _ => "",
    }
}

impl Index {
    pub fn new(tools: Vec<Tool>) -> Self {
        let mut names = Vec::new();
        let mut docs = Vec::new();
        let mut frequency = HashMap::new();
        for tool in tools.into_iter().filter(|t| t.name != "tool.search") {
            let name = tool.name.into_owned();
            let namespace = name.split_once('.').map_or("", |p| p.0);
            let description = tool
                .description
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let mut counts = HashMap::new();
            for (field, weight) in [
                (name.as_str(), 3.0),
                (aliases(&name), 2.6),
                (family(namespace), 1.8),
                (&description, 1.0),
            ] {
                for word in words(field) {
                    let entry = counts.entry(word.to_owned()).or_insert((0, 0.0_f64));
                    entry.0 += 1;
                    entry.1 = entry.1.max(weight);
                }
            }
            for word in counts.keys() {
                *frequency.entry(word.clone()).or_insert(0) += 1;
            }
            names.push(name);
            docs.push(counts);
        }
        // Precompute BM25 contributions once. No schemas or user queries are cached.
        let n = docs.len() as f64;
        let length = |d: &HashMap<String, (u32, f64)>| d.values().map(|v| v.0).sum::<u32>() as f64;
        let avg = docs.iter().map(length).sum::<f64>() / n.max(1.);
        let mut postings = HashMap::<String, Vec<_>>::new();
        for (id, doc) in docs.into_iter().enumerate() {
            let norm = 1.2 * (0.25 + 0.75 * length(&doc) / avg.max(1.));
            for (word, (count, weight)) in doc {
                let idf = ((n + 1.) / (frequency[&word] as f64 + 0.5)).ln();
                let tf = count as f64;
                let score = weight * idf * tf * 2.2 / (tf + norm);
                postings.entry(word).or_default().push((id, score));
            }
        }
        let mut phrases: Vec<_> = postings.keys().filter(|s| !s.is_ascii()).cloned().collect();
        // Keep source intent recognizable even when code routes are disabled.
        if !postings.contains_key("代码") {
            phrases.extend(["代码".to_owned(), "源码".to_owned()]);
        }
        Self {
            names,
            postings,
            phrases,
        }
    }

    pub fn search(&self, query: &str) -> Matches<'_> {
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
                page_size: 8,
            };
        }
        let mut terms = BTreeSet::new();
        for part in query.split_whitespace().filter(|s| !s.contains('=')) {
            let name = part.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if let Some((ns, _)) = name.split_once('.')
                && (ns == "tool" || !family(ns).is_empty())
            {
                return Matches {
                    names: self
                        .names
                        .iter()
                        .find(|s| **s == name)
                        .map(String::as_str)
                        .into_iter()
                        .collect(),
                    page_size: SHORTLIST,
                };
            }
            terms.extend(part.split(|c: char| !c.is_ascii()).flat_map(words));
            terms.extend(
                self.phrases
                    .iter()
                    .filter(|p| part.contains(p.as_str()))
                    .map(String::as_str),
            );
        }
        // No MCP routes for approving, deleting or scanning memories.
        if ["approve", "revoke", "delete", "erase", "remove", "scan"]
            .iter()
            .any(|s| terms.contains(s))
            || (!query.contains("已批准") && query.contains("批准"))
            || ["删除", "清空", "扫描", "撤销记忆"]
                .iter()
                .any(|s| query.contains(s))
        {
            return Matches {
                names: Vec::new(),
                page_size: SHORTLIST,
            };
        }
        if terms.contains("work") && terms.contains("item") {
            terms.insert("workitem");
        }
        let has = |term: &str| terms.contains(term);
        let scope = if has("checkpoint") || has("检查点") {
            Some("checkpoint.")
        } else if has("workitem") || has("工作项") || has("工单") {
            Some("handoff.")
        } else if (has("session") && has("handoff")) || has("会话交接") || has("会话移交") {
            Some("session_handoff.")
        } else if has("knowledge") || has("domain") || has("领域") || has("知识") {
            Some("knowledge.")
        } else if has("memory") || has("记忆") || has("决策") || has("规则") {
            Some("memory.")
        } else if has("code") || has("代码") || has("源码") {
            Some("code.")
        } else {
            None
        };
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
        });
        let mut scores = vec![0.; self.names.len()];
        for term in terms {
            if let Some(entries) = self.postings.get(term) {
                for &(i, score) in entries {
                    scores[i] += score;
                }
            }
        }
        let mut ranked: Vec<_> = self
            .names
            .iter()
            .zip(scores)
            .filter(|(name, score)| *score > 0. && scope.is_none_or(|s| name.starts_with(s)))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        // Avoid filling the page with weak matches on a shared noun.
        if let Some(&(_, best)) = ranked.first() {
            ranked.retain(|(_, score)| *score >= best * 0.4);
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
    fn enabled_router_is_the_catalog() {
        let all = index(true);
        for name in &all.names {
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
        for query in ["handoff", "交接"] {
            let names = index.search(query).names;
            assert!(names[..SHORTLIST].contains(&"handoff.get"));
            assert!(names[..SHORTLIST].contains(&"session_handoff.get"));
        }
    }
}
