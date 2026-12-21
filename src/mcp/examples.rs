//! Short task examples supplement the router's descriptions. They are never
//! used to register tools or grant permission to call them.
pub(super) fn task(name: &str) -> &'static str {
    match name {
        "memory.anchored" => {
            "Which approved decisions refer to this file? 反查锚定到文件的生效决策。"
        }
        "checkpoint.for_symbol" => {
            "Which checkpoints changed this symbol? 哪些检查点修改过这个符号？"
        }
        "graph.backfill" => {
            "Rebuild the cross-domain graph from stored evidence. 从已有证据重建跨域图谱。"
        }
        "graph.traverse" => "Follow two hops from a typed graph node. 从指定节点遍历两跳跨域关系。",
        "graph.anchored" => {
            "Trace a symbol to decisions through the cross-domain graph. 沿跨域图谱反查符号关联的决策。"
        }
        "patterns.distill" => {
            "Distill recurring checkpoint patterns into pending review items. 从重复检查点模式提炼待审候选。"
        }
        "patterns.list" => {
            "List distilled candidates with their evidence chain. 列出提炼候选及其证据链。"
        }
        "memory.search" => {
            "Find memories containing a specific phrase. 按关键词查找包含某段文字的记忆。"
        }
        "memory.list" => "Show the latest reviewed memories. 浏览最近审核通过的记忆。",
        "memory.recall" => {
            "Which project conventions apply before a refactor? 重构前应遵循哪些项目规约？"
        }
        "memory.verify" => "Check for tampered evidence. 检查记忆证据是否遭到篡改。",
        "memory.lifecycle" => {
            "Which confirmed memories are stale or drifted? 哪些已确认记忆已经过期或位点漂移？"
        }
        "memory.lifecycle_sweep" => {
            "Queue drifted memories for review without deleting them. 把漂移记忆送入复查队列且不删除。"
        }
        "memory.explain" => "Who contributed to this memory? 哪些助手参与了这条记忆？",
        "memory.store" => "Propose a new team preference. 提议记住团队偏好。",
        "memory.update" => {
            "Correct a typo without changing the category. 纠正记忆中的错字并保留分类。"
        }
        "memory.supersede" => "Replace a decision with a new constraint. 用新约束替代旧决策。",
        "knowledge.build" => {
            "Extract domain concepts from project documents. 从项目文档提取领域概念。"
        }
        "knowledge.query" => {
            "Find terms awaiting review with include_candidates. 用 include_candidates 查看待审术语。"
        }
        "knowledge.inspect" => "Which document supplied this concept? 这个概念是从哪里提炼的？",
        "knowledge.expand" => {
            "Explore adjacent nodes and relationships around a domain concept. 查看领域概念周围相连的节点。"
        }
        "knowledge.recall" => {
            "Gather approved domain context for a task. 为任务整理已审核的领域上下文。"
        }
        "handoff.prepare" => {
            "Freeze a work item for the next agent. 冻结工单上下文供下个助手接手。"
        }
        "handoff.list" => "Browse work item transfers. 浏览工单交接列表。",
        "handoff.get" => "What stage is this work item at? 这个工单进展到哪一步了？",
        "handoff.context" => "Read the next section of a frozen pack. 翻阅工单快照的下一节。",
        "handoff.accept" => "Claim a prepared work item. 领取已准备好的工单。",
        "handoff.renew" => "Keep an active work item lease alive. 延长当前工单的租期。",
        "handoff.recover" => {
            "Release an expired lease for another owner. 让租约过期的工单可重新领取。"
        }
        "handoff.complete" => "Submit the outcome and close the handoff. 提交结果并结束交接。",
        "handoff.reject" => "Decline an incoming assignment. 拒绝分配给我的工单。",
        "handoff.cancel" => "Withdraw an outstanding transfer. 撤销尚未结束的工单交接。",
        "handoff.refresh" => "Rebuild a stale context pack. 重新生成过时的工单上下文。",
        "session_handoff.create" => {
            "Summarize unfinished work for another session. 为下个会话整理未完成事项。"
        }
        "session_handoff.list" => "Browse portable handoffs. 浏览可移交的会话。",
        "session_handoff.get" => "Look up a session transfer by key. 按幂等键查看会话交接单。",
        "session_handoff.accept" => {
            "Accept a transfer as the successor session. 用后继会话接手交接单。"
        }
        "session_handoff.consume" => {
            "Mark an accepted transfer as used. 标记已接手的会话交接单为已使用。"
        }
        "session_handoff.cancel" => "Withdraw a session transfer. 取消会话交接。",
        "session_handoff.export" => {
            "Publish a handoff envelope to a local Git ref. 将会话交接信封写入本地 Git 引用。"
        }
        "session_handoff.import" => {
            "Load a portable envelope from JSON. 从 JSON 导入会话交接信封。"
        }
        "session_handoff.pull" => {
            "Fetch session transfers from a Git remote. 从远端获取会话交接记录。"
        }
        "session_handoff.resume" => {
            "Pick up a handed-off conversation and check local changes. 接着做移交的会话并核对本地变化。"
        }
        "session.convert" => {
            "Translate a native transcript into the common format. 把原生会话转成通用格式。"
        }
        "session.continue" => {
            "Carry a conversation into a different checkout. 换个工作树继续对话。"
        }
        "checkpoint.list" => "Browse recent work checkpoints. 浏览近期检查点。",
        "checkpoint.show" => {
            "Inspect the changes and validations in one checkpoint. 查看检查点包含的变更和验证。"
        }
        "checkpoint.for_commit" => {
            "Which checkpoint belongs to this Git revision? 用提交哈希定位检查点。"
        }
        "checkpoint.for_pr" => {
            "Find checkpoints linked to a pull request. 按合并请求编号查检查点。"
        }
        "checkpoint.record" => {
            "Propose a checkpoint for completed work. 为已完成的工作记录待审检查点。"
        }
        "checkpoint.correlate" => {
            "Propose links between sessions and commits. 生成会话与提交的关联建议。"
        }
        "checkpoint.export" => "Package confirmed checkpoint evidence. 打包已确认的检查点证据。",
        "code.search" => "Find source snippets containing a term. 搜索含关键词的源码片段。",
        "code.context" => {
            "Locate relevant files and obtain read handles. 定位相关文件并获取读取句柄。"
        }
        "code.read" => "Continue reading source found earlier by handle. 使用句柄接着看源码。",
        "code.def" => "Where is this method declared? 跳到方法的定义位置。",
        "code.explain" => {
            "Which functions invoke this method and what does it call? 解释方法的上下游调用链。"
        }
        "code.neighbors" => "Show symbols one hop away in the graph. 查看与符号直接相邻的节点。",
        "code.impact" => "What would break if this function changed? 修改函数会牵连哪些模块？",
        "code.task" => {
            "Why was retry added and which tests cover it? 为什么修改重试逻辑，有哪些测试和已采纳的约定？"
        }
        "code.history" => {
            "How did earlier versions of this method differ? 追踪方法以前的实现和变迁。"
        }
        "code.commit" => "Compare a commit with its first parent. 对比单次提交与父提交。",
        "code.diff" => "Compare semantic changes across two revisions. 对比两个版本的语义变化。",
        "code.snapshot" => "Export the whole code graph. 导出完整代码图谱。",
        "code.symbols" => "Export only graph symbols. 单独导出图谱符号。",
        "code.edges" => "Export relation edges matching a filter. 按条件导出关系边。",
        "code.health" => {
            "Count unresolved calls and inspect index coverage. 检查未解析调用和索引覆盖率。"
        }
        "code.capabilities" => "Which relations and languages are supported? 支持哪些关系和语言？",
        _ => "",
    }
}
