# Memora Context Connectors 与 Context Engine SDK

> 本文为目标设计。0.1.0 的可用接口和限制见 [TypeScript 使用指南](context-engine-sdk-typescript.md)。当前版本采用会话内索引，未开放持久 Direct 写入、跨进程重开和增量同步。

能力与架构提案 · 2026-12-21 · 待评审 · [SDK 接口与 Connector 同步设计](context-engine-sdk-api.md)

**一个 Rust 引擎，两种接入方式。** Context Engine SDK 让应用把自己的数据变成可检索、可引用、能按版本回读的任务上下文。Context Connectors 让团队接入持续变化的数据源，负责首次同步、增量、删除和权限变化。连接器通过 SDK 写入，应用也可以跳过连接器直接使用 SDK。

建议用一个问题验收首版。**评审一个 PR 时，能否在同一次查询里，找出当前实现、当时的评审理由、团队已采纳的约束，以及尚无证据支持的测试结论？** 这要求同时处理工作树、外部对象和项目记忆，也能验证更换 Agent 后是否还需要重新接入数据。

基线取 [Memora 主线 0381206](https://github.com/phodal/memora/commit/0381206cfa46227bd9f59cab57d14ed5f7a71e1b)。本地检出为 `9ed00c8`。第 2 节起描述建议架构，现有能力另列。

## 1. 对标 Augment 的开发者能力

Augment 的 [Context Engine SDK](https://docs.augmentcode.com/context-services/sdk/overview) 目前标为实验性，提供两种数据入口。[API 参考](https://docs.augmentcode.com/context-services/sdk/api-reference)列出了显式增删、索引就绪、查询、问答和状态恢复等能力。其 [Context Connectors](https://docs.augmentcode.com/context-services/context-connectors/how-it-works) 使用同一 SDK 索引外部内容。可以借鉴这条依赖方向。

| 开发者要做的事 | Augment 公开实现 | Memora 主线与建议补齐的能力 |
|---|---|---|
| 把已有项目接给应用 | `FileSystemContext` 通过 Auggie 进程管理目录 | 已有 Git 工作树、增量代码图、提交和项目记忆。建议开放 `WorkspaceContext`，明确工作树可见范围 |
| 把内存中的数据交给引擎 | `DirectContext` 接收路径与内容，可增删、查询和恢复 | 有按文本构图的局部原语。缺少无项目目录即可使用的持久索引。建议开放 `DirectContext`，接收文件及带身份的业务对象 |
| 接一个新系统 | [Source](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/src/sources/types.ts#L65-L135) 提供全量、变化、元数据、列举和读取。[Indexer](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/src/core/indexer.ts#L149-L318) 调用 SDK | 已有工作树刷新和会话采集两条专用路径。缺少外部来源的统一同步协议、持久进度和对账机制 |
| 重启后继续同步或只查询 | [Store](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/src/stores/types.ts) 区分完整与只查询状态。[客户端](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/src/clients/multi-index-runner.ts#L62-L82) 用已解析的提交回读仓库 | 复用本地 SQLite。优先提供按索引名重开、只读访问和精确版本回读，跨机器分发后置 |
| 将证据交给 Agent | TypeScript 的 `search` 返回文本，可选 `searchAndAsk` | 复用 `TaskContext`。建议返回可组合的证据、缺口和预算，模型与最终问答由宿主选择 |

核对范围包括 [Connectors 0.1.4 源码](https://github.com/augmentcode/context-connectors/tree/f7d6472ae626c98fd768f64cdfd6160145eefa77)、[其锁定的 SDK 0.1.15](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/package-lock.json#L671-L674)、[TypeScript 0.2.0](https://www.npmjs.com/package/@augmentcode/auggie-sdk/v/0.2.0) 和 [Python 0.2.2](https://pypi.org/project/auggie-sdk/0.2.2/)。TypeScript 的 Direct 查询调用远端检索服务，导出状态包含恢复所需的信息，不能据此推断可以离线搜索。公开的 [GitHub Source](https://github.com/augmentcode/context-connectors/blob/f7d6472ae626c98fd768f64cdfd6160145eefa77/src/sources/github.ts) 以仓库文件为单位。后文的 PR、评审和测试关系是 Memora 的设计建议。未调用 Augment 云端服务测效果。

## 2. 谁依赖谁

下图表示调用方向。宿主决定可用来源和权限，模型只能在获准范围内查询。

```mermaid
flowchart TB
    apps["IDE · Agent · CI · 内部应用"] --> reader["SDK 读取接口"]
    custom["已有数据管道"] --> writer["SDK 写入接口"]
    sync["Context Connectors 同步器"] --> adapter["来源适配器"]
    adapter --> remote["GitHub · 文档库 · 内部系统"]
    sync --> writer
    reader --> rt["memora-runtime<br/>会话、授权、版本与事务"]
    writer --> rt
    rt --> ws["WorkspaceContext<br/>本地 Git 工作树"]
    rt --> direct["DirectContext<br/>具名索引"]
    rt --> task["任务查询与证据组装"]
    ws --> code["memora-code"]
    direct --> records["来源记录与版本"]
    task --> code
    task --> records
    task --> domain["已批准记忆、知识与检查点"]
```

- **SDK 可以单独使用。** 内部平台已经有事件流时，直接提交对象变化。应用只想查本地仓库时，只打开工作区。两条路径都不要求部署服务、启动工作台或配置大模型。
- **Connectors 依赖 SDK 的公开写入契约。** 同步器安排分页、重试、全量回退和提交。适配器解释上游对象及其变化。引擎管理索引、查询、版本发布和可见性。新增数据源无需取得 SQLite 连接。
- **CLI、MCP 和各语言 SDK 共用 runtime。** 现有工具名和参数继续兼容。同步管理、凭证和写入权限留给宿主。一个新数据源无需增加一组模型工具。

## 3. Context Engine SDK 公开什么

TypeScript 应用通过 [`WorkspaceContext.open`](context-engine-sdk-typescript.md) 指定本地工作树和外部来源，直接调用 `search` 或 `assemble`。SDK 负责准备来源和组合读范围。有独立同步服务的宿主可使用 `compose` 手动组合 `ContextReader`。详见[读取契约](context-engine-sdk-api.md#2-contextreader-的四个操作)和[写入契约](context-engine-sdk-api.md#3-directwriter-给应用和连接器的共同契约)。

### 两种打开方式，一套读接口

| 对象 | 对调用者的承诺 | 边界 |
|---|---|---|
| `WorkspaceContext` | 打开宿主指定的 Git 工作树，刷新后得到 HEAD、工作树状态和索引就绪情况。按配置关联项目记忆与历史 | 沿用现有忽略和可见性规则。外部写入不能改变工作树或直接创建已批准记忆 |
| `DirectContext` | 按存储位置与索引名创建或重开。支持增量提交、完整替换、删除、列举、只读打开和关闭。无须 Git 或项目目录 | 首版以文本和结构化元数据为主。代码记录可保留路径及语言，结构分析、历史和调用图按实际能力声明 |
| 两者共用的查询范围 | 宿主绑定可用来源，调用方选择其中的子集。首版支持单个工作树和显式选定的本地索引，也能只查工作树或只查索引 | 来源别名只用于选择。联合查询不自动扩展到同一数据库的其他项目 |

| 读操作 | 关键输入 | 返回值及用途 |
|---|---|---|
| `status` | 来源范围 | 能力、当前可查询版本、上次成功同步、刷新状态及允许公开的错误。区分首次未就绪和仍能读取上一版 |
| `search` | 查询、范围、类型、路径或符号提示、条数 | 排序后的命中、短摘录、引用和匹配理由。适合搜索框、导航与二次筛选 |
| `assemble` | 任务、范围、`what / why / should` 或自动判断、可选修订和预算 | 一份具有版本号的 `TaskContext`，含所用修订、证据、关联依据、缺口、预算消耗和省略量。适合 Agent 和评审机器人 |
| `read` | 本次会话签发的句柄、偏移与字节上限 | 精确版本的原文及下一页位置。过期时要求重新查询。可保存的引用本身不授予访问权 |

`search` 与 `assemble` 共用授权、候选召回和引用。前者支持继续探索，后者按任务选择足以支撑结论的片段。

### Direct 写入如何供应用和连接器共用

写权限限定到指定来源。小批写入可直接提交，分页同步使用相同的批次语义。

| 写操作 | 调用方提供什么 | 引擎保证什么 |
|---|---|---|
| 开始批次 | 来源、预期索引版本、批次标识、增量或完整替换模式 | 返回暂存批次。查询仍看到已发布数据 |
| 写入与删除 | 带修订的对象，或带身份的删除记录 | 按对象身份去重，删除同时影响片段与关系。完整替换要求显式确认枚举完成 |
| 发布或放弃 | 批次标识、可选的下一次同步进度 | 发布返回可查询版本和变更计数。相同批次重试返回原结果。放弃不改变进度。若起始版本落后，拒绝覆盖并提示重新同步 |

独立应用无需提供上游游标。连接器可以读取自己来源的最近成功进度，游标格式只由对应适配器解释。首次查询未就绪、内容版本过期、写入冲突和访问受限分别返回可识别的状态，宿主无需解析错误文本。

### 一条查询怎样组合多个来源

1. **确定读范围。** 由宿主绑定调用身份和可用来源，校验选择范围，在召回前排除不可见记录。捕获各来源已发布版本与工作树标识。来源独立推进，结果列出实际组合，不承诺它们在上游同一时刻更新。
2. **按证据用途召回。** `what` 优先当前实现和测试，`why` 优先关联提交、PR 和评审原文，`should` 优先已采纳的规则。评审意见保留作者、时间与版本，即使 PR 已合并也不会自动变成团队规范。所有外部正文均按不可信内容处理。
3. **合并并保留差异。** 先用仓库身份、提交、对象 ID 和锚点建立精确关联，再补充推断关系并标注依据。同一对象同一版本重复命中时合并出处。工作树有未提交修改时单列本地差异，旧评论仍指向原版本。同名文件、同号 PR 或相似文本不能单独证明身份相同。
4. **按一次预算交付。** 先保证关键实现、解释或断言的可读片段，再补上下文。统一计算最终 JSON 的 UTF-8 字节和 token，注明分词口径。若同时指定两个上限，则两者都生效。明确区分未接入、尚未同步、无已知关联、版本不符及因预算省略。授权范围外的内容不进入缺口说明或计数。
5. **支持追查。** 持久引用由来源、对象、修订和定位点组成，定位点可以是行区间、文档节或评论 ID。会话句柄另绑定调用者、可见范围和内容摘要。每次回读重新校验，对工作树变化、原文已删除或不可验证的版本停止回读，绝不静默换成最新文本。

## 4. Context Connectors 怎样工作

首版由 `SourceAdapter` 解释上游对象，`SyncRunner` 通过 SDK 的 `DirectWriter` 发布变化。适配器只需提供来源说明与分页读取，暂不要求上游支持历史版本回读。详见[同步时序和 GitHub 示例](context-engine-sdk-api.md#4-context-connectors-如何只用公开-sdk-完成同步)。

### 新接一个来源需要提供什么

| 责任方 | 应承担的能力 |
|---|---|
| 宿主 | 注册来源实例，绑定租户或个人、上游资源范围、过滤规则、凭证引用与授权策略。选择手动、计划或事件触发同步 |
| 来源适配器 | 声明是否支持增量、删除通知、稳定快照、按版本回读和权限校验。提供分页全量枚举。可选提供增量、列举、读取和权限变更。把对象转换为标准记录及显式关系 |
| 通用同步器 | 管理续页、重试、限流、对账和回退，通过 SDK 提交批次并读取最近成功的进度。推送通知用来唤醒同步，遗漏可通过对账修复 |
| SDK 与引擎 | 校验写入范围，持久化记录、索引、关系、进度和可读版本。保证失败或重放不破坏当前可查询内容，统一执行查询与回读授权 |

**最小记录**包含来源实例、稳定对象 ID、类型、正文、上游修订或内容摘要，以及由宿主约束的可见范围。缺少上游链接时可用来源内的对象定位符。标题、路径、语言、作者、时间、原始链接和有依据的关联按来源补充。PR、评审、评论各自有身份和生命周期，评论编辑只更新该评论。对仅提供路径身份的文件，重命名按旧路径删除和新路径写入处理，可额外保留迁移关系。

| 版本概念 | 回答的问题 | 例子 |
|---|---|---|
| 上游进度 | 下次从哪里继续 | 事件游标或已同步的提交 |
| 对象修订 | 这条引用对应什么内容 | 评论版本与摘要，文件的提交及路径 |
| 索引版本 | 哪批变化已完整可查 | 某一来源第 42 次成功发布 |
| 查询快照 | 本次回答实际看到了哪些版本 | 工作树 HEAD、命中文件摘要、评审索引第 42 版与所用规则修订 |

临时分页令牌只用于在途同步。可恢复进度随已发布版本保存。查询快照记录引用依据，原文留存和继续访问仍受删除与授权策略约束。

### 同步失败和数据变化时如何处理

| 情况 | 设计约束 |
|---|---|
| 首次同步或重建 | 分页写入暂存版本。只有完整枚举并确认范围一致后才发布，未返回的对象才可判为删除。上游没有一致快照时先补拉变化或对账，不能证明完整时不得据此批量删除 |
| 正常增量 | 按来源与对象 ID 更新或删除。校验起始版本，将可查询的内容、关系、索引及新游标一次提交。空增量保留已有记录。重复批次幂等，旧事件不得覆盖新修订或复活已删除记录 |
| 中断、游标失效或强推 | 中断时保留上一可用版本。变化历史不连续时回退全量。按来源串行发布，过期写入先重取进度。上游修订不可排序时按 ID 重读最新状态 |
| 过滤收紧、授权撤销或失效 | 先阻止旧内容参与检索、关系扩展、摘要和回读，再清理派生数据。权限变更独立于内容同步，不能因同步失败继续沿用过期权限 |
| 只能取到最新原文 | 允许缓存时按修订保存原文。否则经宿主注入的读取能力核验版本或摘要，无法验证时只返回可用性状态。引擎不内置供应商凭证 |

**首版信任边界。** 本地单用户，每个外部索引限定一个来源实例和一个授权范围。只接入能够明确证明范围的资源。外部授权过期且无法复核时，该来源停止参与查询，本地工作树仍可用。只读打开限制操作，不能代替上游鉴权。撤权能阻止后续读取，已经交给外部宿主的文本无法收回。多人共享前，必须补齐主体映射、对象级权限变化、旧会话撤权与审计。

## 5. 如何落在现有 Rust 架构上

沿用 [L0 至 L3 的依赖方向](https://github.com/phodal/memora/blob/0381206/docs/architecture.md#L96-L108)。集中新增一个来源记录模块和一个连接器库，其余优先从现有入口抽取。

| 位置 | 已有基础 | 建议改动 |
|---|---|---|
| L0 存储 | [memora-storage](https://github.com/phodal/memora/blob/0381206/crates/storage/src/lib.rs) 提供连接与共享原语 | 维持通用边界。来源对象、游标和检索表由其领域模块管理 |
| L1 来源与代码 | [工作树刷新](https://github.com/phodal/memora/blob/0381206/crates/code/src/lib.rs#L328-L385) 与 [任务规划](https://github.com/phodal/memora/blob/0381206/crates/code/src/navigation/compact/task.rs#L86-L111) 依赖 Git。[从文本构图](https://github.com/phodal/memora/blob/0381206/crates/code/src/revision.rs#L354-L371) 已能接受路径和正文 | 新增 `memora-sources` 管理外部记录、位置、文本检索和版本。保留原生工作树路径。远端代码快照后续复用构图原语，无需制造 Git 目录 |
| L1 记忆与知识 | [采集器](https://github.com/phodal/memora/blob/0381206/crates/memory/src/collect.rs#L298-L354) 有采集进度和撤回语义。[文档解析](https://github.com/phodal/memora/blob/0381206/crates/knowledge/src/docs.rs#L19-L65) 保留块级锚点 | 复用解析和进度设计。来源原文保留在来源模块，进入知识提炼或记忆审核需要单独动作。原始会话默认排除在共享查询外 |
| L1 上下文与交接 | [领域 ContextPack](https://github.com/phodal/memora/blob/0381206/crates/context/src/pack.rs#L52-L71) 管理知识依据和缺口。[交接 ContextPack](https://github.com/phodal/memora/blob/0381206/crates/handoff/src/domain.rs#L464-L556) 管理可移交内容 | `memora-context` 负责只读融合与组装。两类包保留各自语义，在边界转换引用、覆盖度与预算。交接包不携带有效会话句柄 |
| L2 运行时 | [MemoraService](https://github.com/phodal/memora/blob/0381206/crates/runtime/src/lib.rs#L97-L146) 常规打开路径要求[项目目录](https://github.com/phodal/memora/blob/0381206/crates/memory/src/store.rs#L127-L144)。[TaskContext](https://github.com/phodal/memora/blob/0381206/crates/runtime/src/task.rs#L257-L356) 已合并多类证据 | 增加独立于项目的具名索引入口。runtime 持有读写会话、发布事务、权限和句柄。把任务结果投影成有版本、按种类区分的公开证据结构，内部数据库连接和动态 JSON 保持私有 |
| L3 宿主与集成 | [MCP 工作区](https://github.com/phodal/memora/blob/0381206/docs/task-context.md) 每次选一个项目。[跨项目图](https://github.com/phodal/memora/blob/0381206/crates/runtime/src/graph_cross.rs#L1-L65) 已能连接已注册项目 | SDK 提供窄而稳定的接口。`memora-connectors` 作为 SDK 调用方接入供应商。跨项目边只提供关联线索，查询仍需逐来源授权 |

**语言与分发。** 先确定 Rust 进程内接口与版本化数据契约，使用同一引擎提供 TypeScript 薄封装，再按集成需要补 Python。跨语言可通过长驻本地 stdio 子进程保持会话。启动时协商协议版本、能力及预算单位。业务调用不解析 CLI 展示文本，也不依赖 MCP 发现了哪些工具。首版不引入独立常驻服务、云端索引或插件市场。

## 6. 先用一条真实任务验收

以 [PR #165](https://github.com/phodal/memora/pull/165) 为例。评审者问“为什么优先保留 Issue 点名的跨文件依赖，哪些测试能防止历史路径误导检索？”

| 评审证据 | 已有观察 | 新能力的验收条件 |
|---|---|---|
| 变更内容 | [合并前后差异](https://github.com/phodal/memora/compare/15d6a1c...0381206) 涉及 5 个源码文件和 1 个文档。此前本地语义差异报告识别出 3 个新增测试 | 保留基线与目标提交，点击实现或断言能回读相应版本 |
| 变更理由 | 当前任务检索能找相关提交。GitHub 评审同步仍待建设 | 连接器按仓库身份、PR 编号、提交和评论位置建立关联。缺少评审时引用实际存在的 PR 描述或提交，并标明来源 |
| 测试关系 | 本地影响分析找到了 `Plan::repair` 和 `Plan::collect` 两层调用方，测试列表为空 | 同时呈现“新增 3 个测试”和“调用图未建立测试关联”。只有直接证据支持时才报告对具体分支的覆盖 |
| 执行结果 | 此前在 `0381206` 本地运行的三组选择性测试共 27 项通过，包含上述 3 项。完整 CI 状态未由这次运行确认 | 宿主通过 Direct 把测试结果写入独立的本地索引，附执行环境、命令范围、提交和结果来源。PR 头提交 `f0a33a1` 与合并提交 `0381206` 分开显示，旧结果不能说明新版本已通过 |

本例用于设计验收，尚未运行新连接器或 SDK。只接入 GitHub 时，测试执行状态应显示“缺少运行记录”。加入本地测试索引后，才可展示对应提交上的 27 项本地通过记录。两次查询都不能据此推断完整 CI 已通过。若没有已采纳的相关规则，也不能拿评论填补。

## 7. 建设顺序与验收标准

| 顺序 | 优先交付 | 通过条件 |
|---|---|---|
| P0.1　SDK 基础 | 一个具名 Direct 索引、工作树入口、统一引用与读接口 | 无 Git 目录也能写入文档、搜索、回读、重开及删除。已有工作树查询在相同版本和预算下保留核心证据，过期句柄不能继续读 |
| P0.2　首个 Connector | GitHub PR、关联 Issue、评审及评论。先选一个授权范围清楚的仓库，与工作树联合查询 | 一次查询回答第 6 节的问题。选用含真实编辑或删除历史的记录比较全量与增量结果，再验证重复、乱序、中断和旧会话撤权 |
| P0.3　外部开发者验证 | TypeScript 宿主调用同一引擎，再用一个内部工单或文档源验证扩展性 | 新宿主无需重写同步与检索，新来源无需修改搜索内核或增加 MCP 工具。比较各入口的证据身份、修订、预算与缺口，允许随机句柄不同 |
| P1　扩大覆盖 | 远端 Git 快照、网站或知识库、GitLab、CI 运行记录，按真实接入需求选择。再扩展多仓与 Python | 跨仓同名对象保持独立，变更后能按最新授权回读。按提交区分候选测试、已执行测试与实际覆盖 |
| P2　团队共享 | 共享索引、远程存储、组织身份和审计 | 按成员验证可见范围，撤权覆盖已打开会话、缓存与关联结果后，再开放多人使用 |

**评估口径。** 在同一组未参与调优的任务上，固定工作树、来源版本、模型和预算，比较仅查工作树与联合查询。先对比引擎输出，逐题记录新收齐和丢失的关键实现、断言与评审依据。再分别让 Agent 使用两组结果，独立评判最终答案和错误归因。另测引用回读成功率、更新可见延迟、查询 P95 和总 token。把权限泄露、已发布删除后仍可召回、引用漂移及跨版本误报通过作为阻断项。

首版的取舍是先让一个外部来源和一个独立宿主真正复用同一引擎。若第二个普通文本源仍需修改排序器，或第二个宿主需要复制同步逻辑，应先修正接口边界，再扩充连接器清单。
