# Memora Handoff：Domain Model 与 MCP API Specification

> Status: Proposed  
> Date: 2026-12-19  
> Repository: https://github.com/phodal/memora  
> Related: #12 Memora Knowledge / Domain IR / Context Graph

## 0. 摘要与设计决策

Memora Handoff 解决跨 Agent、跨 Session 的工作连续性问题：把一个任务当前的目标、进度、决策、代码位置、已批准知识和验证证据，组织成可追溯、可校验、可按需读取的交接包，让另一个 Agent 能够接着做，而不必要求用户重新解释项目背景。

**核心定义：Handoff 是一次有来源、有版本、有证据的工作上下文交接；Context Pack 是交接时冻结的上下文快照。**

本设计沿用 Memora 现有的 Local-first、Project-scoped、Human-reviewed 原则，不建立第二套 Memory 或 Transcript 数据库。

### 0.1 关键决策

1. Work-centric，而不是 Session-centric。WorkItem 是持续工作的身份；Session 是参与工作的一次 Agent 对话；Handoff 是两个执行上下文之间的交接事件。
2. Handoff 不等于 Resume。Memora 不尝试迁移模型内部状态、Prompt Cache、Tool Runtime、进程或凭证。它交接可验证的工作事实和上下文，由目标 Agent 自己启动或恢复。
3. Context Pack 不等于 Memory。Pack 是面向某次交接的有界快照；Memory 是经过治理、可跨任务复用的长期知识。
4. 复用现有来源。已批准 Memory、Code Index / Graph、Session Evidence 和后续 Domain IR 是来源；Handoff 只保存引用、快照和交接过程。
5. 保留证据与认知状态。Observed、Declared、Inferred、Hypothesis 必须区分；测试声明不等于测试执行，模型候选不等于事实。
6. 先确定性、后模型。第一阶段使用现有检索和结构化输入装配 Context Pack，不要求新增模型或图数据库。
7. 交接不转移授权。上一个 Agent 的文字、命令或建议不是当前用户的授权；Push、Deploy、Delete、发送消息等外部副作用仍需要当前用户明确批准。
8. Handoff 完成不代表 WorkItem 完成。它只表示这次交接已处理并记录结果，不自动关闭任务，也不自动把内容提升为已批准 Memory。

### 0.2 非目标

- 不实现通用 Agent Runtime、消息总线或多 Agent 调度器。
- 不迁移 Claude Code / Codex / Cursor 等 Agent 的私有运行时状态。
- 不将完整原始 Transcript 默认复制到 Handoff。
- 不替代 Git、Issue Tracker、CI 或现有项目管理系统。
- 不在第一阶段实现跨设备同步、云端托管或团队权限系统。
- 不把所有 Code Symbol 自动转换成 DDD Aggregate / Bounded Context。
- 不自动批准模型生成的记忆、领域关系或交接结论。

## 1. 与现有 Memora 架构的关系

当前架构已经提供 Handoff 所需的大部分底层能力：

| 现有模块 | 当前职责 | Handoff 如何复用 |
| --- | --- | --- |
| memora-storage | SQLite 连接、迁移辅助、通用 ID / 时间类型 | 提供持久化基础，不承载 Handoff 业务规则 |
| memora-memory | Memory、Evidence、审核状态、来源与审计 | 提供已批准知识、决策、规则和来源证据 |
| memora-code | 文件、Symbol、调用与依赖索引 | 提供代码定位和结构关系 |
| memora-context | Memory / Session / Code 检索和字节预算装配 | 提供 Context Pack 的召回基础 |
| memora-runtime | MemoraService 与应用编排 | 承载 HandoffService、ContextPackBuilder 和生命周期 |
| src/mcp.rs | 当前 stdio MCP 工具适配 | 暴露 handoff.* 工具；不承载领域规则 |

当前 MCP Server 已有 memory.list/search/recall/explain/store/update/supersede，并可选择启用 code.search。新增 Handoff 工具应继续使用项目绑定的 MemoraService 和现有 Agent Label，不引入任意 SQL 或文件访问工具。

### 1.1 Session 的现状和边界

crates/context/src/session.rs 当前提供 SessionQuery、SessionHit、SessionWindow，可搜索已导入的会话消息并读取有限消息窗口。这是历史会话证据查询，不是完整的、稳定的 Agent Session Registry：

- 当前 Session 名称可能从 Agent transcript 文件名或位置派生。
- 不同 Agent 的原生 Session ID 和 Transcript 格式不同。
- 导入记录不保证包含所有 Tool I/O、隐藏状态或 Agent 内部缓存。
- 不应把文件路径、数据库 rowid 或文件名直接当作跨设备稳定 Session 身份。

因此，Handoff 第一阶段定义独立的 SessionRef（外部 Session 身份引用），允许关联已有导入记录，但不要求先重写 Session Import。后续再增加稳定的导入身份映射。

### 1.2 建议的代码放置

第一阶段不新建 memora-handoff crate。Handoff 会协调 Memory、Code、Context 和 Workspace Snapshot，属于 L2 应用编排：

- 在 memora-runtime 增加 handoff 模块和 HandoffService。
- Handoff 的表由 runtime 领域模块拥有；storage 继续只负责通用连接与迁移。
- ContextPackBuilder 通过只读 Provider 接口访问 Memory、Code 和 Domain Context。
- MCP adapter 只做参数校验、Actor 传递、调用服务和序列化。
- Code Provider 仅在 MCP Server 显式启用 code 能力时注入；不可绕过现有 opt-in 边界。

当 Domain Model 稳定并有独立复用需求时，再考虑拆 crate。
