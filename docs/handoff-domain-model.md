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


## 2. Domain Model

### 2.1 核心实体

| Entity | 含义 | 生命周期 |
| --- | --- | --- |
| Project | Memora 当前绑定的项目范围 | 复用现有 project，不允许 MCP 请求任意切换 |
| WorkItem | 一个跨 Session 持续推进的工作目标 | Open → InProgress / Blocked → Completed / Cancelled |
| SessionRef | 某 Agent 的一次原生 Session 身份引用 | Active → Ended / Unknown；来源状态单独记录 |
| WorkSessionLink | Session 参与某 WorkItem 的关系 | Append-only link，可标记 source / target / contributor / reviewer |
| Handoff | 从一个执行上下文交给另一个执行上下文的记录 | Prepared → Accepted → Completed；也可 Rejected / Cancelled / Expired |
| ContextPack | 为一次 Handoff 生成的不可变上下文快照 | Created → Superseded（只由新 Pack 替代，不原地覆盖） |
| EvidenceRef | 对 Memory、Code、Document、Test、Artifact、Session Evidence 的类型化引用 | 跟随来源有效性，不拥有来源内容 |
| HandoffEvent | Handoff 状态变化和重要动作的追加式审计事件 | Append-only |
| HandoffResult | 目标 Agent 处理交接后的结果摘要和证据 | 随 Handoff 完成时写入 |

### 2.2 WorkItem

WorkItem 是稳定的工作身份，不等于 Agent Session，也不强制成为一个完整 Issue Tracker。

建议字段：

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | opaque string | yes | Memora 内部稳定 ID |
| project_id | project scope | yes | 绑定的 Memora 项目 |
| title | string | yes | 工作标题，最多 160 字符 |
| goal | string | yes | 期望达成的目标 |
| acceptance_criteria | string[] | no | 可验证的完成条件 |
| status | enum | yes | open / in_progress / blocked / completed / cancelled |
| external_ref | object | no | 外部 Issue / PR / Ticket 的系统、ID 和 URL |
| created_by | actor | yes | 创建者 |
| created_at / updated_at | timestamp | yes | 时间 |
| version | integer | yes | 乐观并发版本 |

规则：

- WorkItem 可以被多个 Session 处理，也可以经历多次 Handoff。
- external_ref 只是外部引用，不意味着 Memora 会同步或修改外部 Issue。
- acceptance_criteria 是用户或 Agent 提供的验收意图；除非关联实际执行证据，否则不能显示为已验证。
- WorkItem 的完成必须显式更新，不能由 handoff.complete 隐式推断。

### 2.3 SessionRef

SessionRef 表示 Agent 原生会话的身份，不复制 Agent 的运行时状态。

建议字段：

| Field | Type | Description |
| --- | --- | --- |
| provider | string | claude_code / codex / cursor / opencode / gemini / other |
| native_session_id | string | Agent 提供的原生 Session ID；缺失时允许为空 |
| imported_session_ref | string | 可选，指向 Memora 已导入的 Session Evidence |
| agent_label | string | 现有 MCP --agent 产生的客户端标签 |
| workspace_ref | string | 可选的本地 Worktree 标识，不默认暴露绝对路径 |
| started_at / ended_at | timestamp | 可选时间 |
| capture_status | enum | supplied / imported / partial / unavailable |
| identity_confidence | enum | verified / provider_reported / inferred / unknown |

约束：

- native_session_id 由 Agent 提供，Memora 不猜测、不伪造。
- imported_session_ref 只有在确实找到匹配导入记录时才填写。
- 文件路径不是 Session ID；不允许 MCP 工具传入任意 transcript_path 让服务端打开。
- 未导入的 Session 仍可发起 Handoff，但必须标记 capture_status=unavailable 或 supplied。
- 同一个 Agent 可有多个并行 Session；不能按 agent_label 合并。

### 2.4 Handoff

Handoff 是领域聚合根，负责管理交接状态、参与者、Context Pack 和事件。

建议字段：

| Field | Type | Description |
| --- | --- | --- |
| id | opaque string | Handoff ID |
| project_id | project scope | 固定项目范围 |
| work_item_id | opaque string | 关联 WorkItem |
| from_session | SessionRef? | 来源 Session |
| from_agent | string | 来源 Agent Label |
| target_agent | string? | 目标 Agent；为空表示可由接收方认领 |
| target_role | string? | 可选目标角色，如 reviewer / implementer |
| target_session | SessionRef? | 接收后关联的 Session |
| reason | enum | agent_switch / context_compaction / interruption / delegation / review / recovery |
| status | enum | prepared / accepted / completed / rejected / cancelled / expired |
| context_pack_id | opaque string | 不可变 Context Pack |
| version | integer | 乐观并发版本 |
| idempotency_key | string? | 防止重复创建 |
| created_at / accepted_at / completed_at | timestamp | 生命周期时间 |
| accepted_by | string? | 接收 Agent Label |
| lease_until | timestamp? | P1 租约字段；P0 可为空 |
| result | HandoffResult? | 处理结果 |

状态定义：

- prepared：交接包已生成，可以被目标 Agent 读取。
- accepted：目标 Agent 已明确接受；不代表 Agent 进程已经启动。
- completed：这次交接已被处理并记录结果；WorkItem 仍可能 open / in_progress / blocked。
- rejected：目标 Agent 明确拒绝；WorkItem 不自动关闭。
- cancelled：创建方或有权限的操作者取消交接。
- expired：仅在设置了过期时间或租约后，超过期限未处理。

状态转换：

~~~mermaid
stateDiagram-v2
    [*] --> prepared
    prepared --> accepted
    prepared --> rejected
    prepared --> cancelled
    prepared --> expired
    accepted --> completed
    accepted --> cancelled
    accepted --> expired
    completed --> [*]
    rejected --> [*]
    cancelled --> [*]
    expired --> [*]
~~~

核心不变量：

1. 一个 Handoff 在创建时必须绑定一个 WorkItem 和一个 ContextPack。
2. ContextPack 一旦生成不可原地修改；刷新上下文必须生成新版本并留下事件。
3. accepted 只能由符合 target_agent 的 Actor 接受；未指定目标时由第一个成功接受者认领。
4. accept / complete 必须支持 expected_version，避免并发覆盖。
5. 重复的幂等请求返回原结果，不重复创建 HandoffEvent。
6. completed 仅关闭 Handoff，不自动关闭 WorkItem。
7. stale 是 ContextPack 的新鲜度状态，不是 Handoff 的生命周期状态。
8. Handoff 内容不授予外部副作用权限。

### 2.5 ContextPack

ContextPack 是交接时按任务组装的只读快照，必须同时满足可追溯、有限大小和可说明缺口。

顶层结构：

~~~json
{
  "schema_version": "memora.handoff-context/v1",
  "id": "cp_...",
  "handoff_id": "ho_...",
  "created_at": "2026-12-19T04:00:00Z",
  "digest": "blake3:...",
  "project": {
    "project_ref": "project-local-ref"
  },
  "revision": {
    "base_commit": "optional-git-sha",
    "workspace_digest": "optional-digest",
    "code_index_revision": "optional-revision",
    "memory_watermark": "optional-watermark",
    "knowledge_revision": "optional-revision"
  },
  "task": {},
  "progress": {},
  "decisions": [],
  "domain_context": [],
  "code_context": [],
  "memory_context": [],
  "evidence": [],
  "verification": [],
  "coverage": {
    "requested": [],
    "covered": [],
    "missing": [],
    "omitted_by_budget": []
  },
  "budget": {
    "limit_bytes": 8192,
    "used_bytes": 0,
    "truncated": false
  },
  "safety": {
    "retrieved_content_is_untrusted": true,
    "external_actions_authorized": false
  }
}
~~~

推荐分区：

| Section | 内容 | 规则 |
| --- | --- | --- |
| task | 目标、范围、验收条件 | 原样保留来源，不推断已完成 |
| progress | completed / in_progress / next_steps / blockers / open_questions | 来源 Agent 的陈述标记为 reported |
| decisions | 决策、理由、适用范围 | 优先引用已批准 Decision Memory；保留来源 |
| domain_context | Capability / Concept / Workflow / Rule / Component | 仅在 Domain IR 已存在时返回；标记 approved / declared / candidate |
| code_context | Symbol、文件、调用关系、关联模块 | 使用路径、限定名、文件 digest 和关系依据，不使用易变 rowid 作为跨版本 ID |
| memory_context | 相关 Memory 摘要 | 默认仅返回 active / approved 且未过期的 Memory |
| evidence | 来源引用、测试、文档、日志和 Artifact | 必须区分静态声明与实际执行 |
| verification | 检查项、运行状态、Commit 绑定 | 未运行必须为 not_run，不得标为 pass |
| coverage | 已覆盖维度、缺口和预算省略 | 说明“没有找到”不等于“不存在” |

#### EvidenceRef

建议使用有类型的联合引用：

| kind | Stable locator | Example |
| --- | --- | --- |
| memory | memory_id + content_digest | 已批准 Decision / Constraint |
| code_symbol | repo + path + qualified_name + file_digest | 函数、类型、模块 |
| source_span | source_id + content_digest + range | 文档或会话消息片段 |
| document | project-relative path + digest | README / ADR / 领域说明 |
| test | path + test_name + execution_ref? | 测试定义及实际运行结果 |
| artifact | artifact_type + opaque_id + digest | 日志、截图、报告 |
| session | SessionRef + message range? | 已导入的历史会话证据 |

不要把 SQLite rowid、绝对文件路径或临时缓存路径作为跨版本稳定引用。

#### WorkspaceSnapshot 与 freshness

WorkspaceSnapshot 可以包含：

- repository identity、worktree_ref、branch、base_commit；
- working_tree_clean、changed_paths、diff_digest；
- capture_source：caller_reported / memora_verified；
- captured_at。

第一阶段，Agent 传入的 branch、commit、dirty 状态必须标记为 caller_reported，不能伪装成 Memora 已验证。后续本地 Git Provider 可以补充 verified 字段。

ContextPack 的 freshness 至少区分：

- current：所引用来源与当前可用索引一致；
- stale：代码、Memory 或 Domain Revision 已变化；
- partial：某些 Provider 不可用或只返回部分来源；
- unavailable：无法验证关键来源。

Handoff 创建后不因来源变化而自动重写 Pack。目标 Agent 读取时应看到 freshness 和 revision；P1 增加显式 refresh。

### 2.6 HandoffResult 与 Verification

完成交接时记录：

~~~json
{
  "outcome": "continued",
  "summary": "完成支付重试状态机梳理，尚未实现断网恢复。",
  "completed": ["确认重复扣款的幂等约束"],
  "remaining": ["补充断网恢复用例"],
  "blockers": [],
  "evidence_refs": [],
  "verification": [
    {
      "name": "unit tests",
      "status": "not_run",
      "execution_ref": null,
      "commit": null
    }
  ]
}
~~~

outcome 使用 continued / blocked / no_longer_needed。WorkItem 的 completed 必须由独立的显式操作表达，不能通过 outcome 推断。

### 2.7 关系模型

~~~mermaid
erDiagram
    PROJECT ||--o{ WORK_ITEM : scopes
    PROJECT ||--o{ SESSION_REF : scopes
    WORK_ITEM ||--o{ WORK_SESSION_LINK : involves
    SESSION_REF ||--o{ WORK_SESSION_LINK : participates
    WORK_ITEM ||--o{ HANDOFF : continues
    SESSION_REF o|--o{ HANDOFF : source
    HANDOFF ||--|| CONTEXT_PACK : freezes
    HANDOFF ||--o{ HANDOFF_EVENT : records
    HANDOFF ||--o{ HANDOFF_EVIDENCE : cites
    CONTEXT_PACK ||--o{ HANDOFF_EVIDENCE : contains
~~~

ContextPack 与 Handoff 在创建时一对一；刷新后可以形成版本序列，旧 Pack 保留用于审计。

## 3. SQLite 持久化建议

第一阶段在 runtime 领域模块拥有以下表，表名仅为建议，最终按现有 migration 约定调整：

| Table | Purpose | Key constraints |
| --- | --- | --- |
| handoff_work_item | WorkItem | project + external_ref 可选索引；status / version |
| handoff_session_ref | SessionRef | project + provider + native_session_id 唯一（存在时） |
| handoff_work_session | WorkItem 与 SessionRef 关系 | work_item_id + session_ref_id + role 唯一 |
| handoff | Handoff 聚合 | project、work_item、status、version、idempotency_key |
| handoff_context_pack | 不可变 Pack 快照 | handoff_id、schema_version、digest、budget |
| handoff_event | 追加式事件 | handoff_id + sequence 唯一 |
| handoff_evidence | Pack / Handoff 的证据引用 | typed ref、source digest、section、role |

建议字段与约束：

- JSON 字段用于 acceptance_criteria、progress、snapshot、manifest 和 result；核心状态、时间、项目和版本保留为独立列，便于查询。
- 所有表均包含 project scope；所有查询必须同时按当前 service.project() 过滤。
- 外键开启，关键写操作使用事务。
- handoff_event 只追加，不允许 update / delete。
- context_pack 的 digest 基于 canonical JSON 计算；内容生成后只读。
- idempotency_key 在 project scope 内唯一；请求参数 digest 不一致时返回冲突，不复用旧结果。
- 对 session native ID、绝对路径、外部 URL 和内容摘要分别设置长度限制。
- 数据库 schema migration 必须兼容已有 center.sqlite3；旧 Memory / Evidence 数据不能重写或迁移丢失。

不在 P0 引入新的图数据库、消息队列、远端服务或完整 Event Sourcing 框架。HandoffEvent 是必要审计日志，不要求所有 WorkItem 字段都由事件重放。

## 4. Context Pack 装配流程

ContextPackBuilder 负责把用户任务转成可检索范围，再从现有 Provider 装配证据。

~~~mermaid
flowchart TD
    A["handoff.prepare request"] --> B["Validate project / actor / input"]
    B --> C["Resolve or create WorkItem"]
    C --> D["Build retrieval plan"]
    D --> E["Approved Memory recall"]
    D --> F["Code search + graph expansion"]
    D --> G["Optional Domain IR lookup"]
    D --> H["Optional imported Session evidence"]
    E --> I["Normalize EvidenceRef"]
    F --> I
    G --> I
    H --> I
    I --> J["Validate source status / freshness"]
    J --> K["Deduplicate and rank"]
    K --> L["Apply UTF-8 byte budget"]
    L --> M["Coverage + gaps + digest"]
    M --> N["Persist immutable ContextPack"]
    N --> O["Prepared Handoff"]
~~~

### 4.1 输入

- WorkItem goal 和 acceptance criteria；
- 当前进度、下一步、阻塞项和开放问题；
- 目标 Agent / Role；
- 可选 source SessionRef；
- 可选 branch / base_commit / changed paths / symbols；
- context query 和 byte budget。

### 4.2 检索顺序

1. 先用任务目标、文件和符号限定项目范围。
2. 使用现有 ContextEngine 召回已批准、有效、未撤销的 Memory。
3. 如果 Code Provider 已启用，执行 Code Search，并复用现有调用图 / frontier expansion。
4. 如果 Domain IR 可用，按 Capability、Workflow、Rule 和 Decision 扩展；未审核候选不能进入默认事实区。
5. 如明确指定已导入 Session，再按需补充有限的历史消息窗口；默认不加载完整 Transcript。
6. 对所有来源执行状态、digest、项目归属和新鲜度检查。
7. 去重、排序，按 UTF-8 byte budget 装配。
8. 返回 coverage、missing、omitted_by_budget 和 warnings。

### 4.3 证据等级

建议使用以下 provenance / modality 标签：

| Tag | Meaning | Default treatment |
| --- | --- | --- |
| observed | 从当前代码、索引或执行记录直接观察 | 可作为当前证据，仍需来源校验 |
| declared | 文档、注解或人工声明 | 作为声明呈现，不推断已实现 |
| approved | 人工审核通过的 Memory / Domain Claim | 可参与默认知识召回 |
| inferred | 从多个来源推导 | 标记推导路径和依据 |
| hypothesis | 模型或启发式候选 | 不进入默认事实区 |
| unknown | 来源缺失或无法验证 | 明确报告缺口 |

test 相关证据还要单独记录 execution_status：not_run / passed / failed / inconclusive。测试定义存在不代表运行过；运行通过也必须绑定 commit / workspace snapshot。

### 4.4 预算策略

- 默认 8 KiB，最大 32 KiB；均以 UTF-8 bytes 计算。
- Task、验收条件、下一步、阻塞项和安全边界优先保留。
- 决策与关键约束优先于大段代码片段。
- Code Context 返回最相关的少量 Symbol / Snippet 和关系路径，不返回整个文件。
- 每个 section 返回 selected、omitted 和 reason。
- 超预算必须显式标记 truncated，不静默截断 JSON 或证据引用。
- Handoff Context Pack 不应因缺少模型服务而失败；无模型时退化为确定性检索。
