# Memora 的边界、数据流与演进

## 一个项目，两种读者

人需要查找原始历史，判断证据是否充分。Agent 只需要获得这次任务可以使用的片段。两者共用一个绑定项目的 `Center`，开放的读取范围不同。多客户端只需各自运行 stdio 进程，使用同一 SQLite 文件。嵌入其他宿主时直接使用 Rust 库。

```mermaid
flowchart LR
    A[Agent logs and project rules] -->|read only| B[discover and scan]
    B --> C[(SQLite)]
    C --> D[Local search and explain]
    D --> E[Select observations and distill]
    E --> F[Pending]
    G[Agent proposal] --> F
    F --> H[Local review]
    H --> C
    C --> I[Project, state, validity, support]
    I --> J[FTS5 ranking and budget]
    J --> K[MCP clients]
    C -. rebuild .-> L[FTS5]
    L --> J
```

## 核心 crate 和宿主

宿主 `memora` 调用 `memora-context` 和 `memora-memory`。启用 `code` 后，Context Engine 还会调用 `memora-code`。代码索引复用记忆库的敏感内容过滤和可选本机向量客户端。它们按项目共用 SQLite 连接，桌面应用继续独立构建。

| 层 | 职责 | 对外入口 |
|---|---|---|
| [memora-memory](../crates/memory/src/lib.rs) | [采集](../crates/memory/src/collect.rs)、[领域规则](../crates/memory/src/domain.rs)、[证据与审核](../crates/memory/src/store.rs)、可选的本机整理和索引 | `MemoryStore` |
| [memora-code](../crates/code/src/lib.rs) | [语法解析](../crates/code/src/parse.rs)、增量索引、[符号与调用搜索](../crates/code/src/search.rs) | `CodeIndex` |
| [memora-context](../crates/context/src/lib.rs) | 只读检索、排序、[字节预算](../crates/context/src/context.rs)、命中解释、试算和[历史会话](../crates/context/src/session.rs) | `ContextEngine::for_store(&store)` |
| [memora](../src/lib.rs) | 兼容原有 `Center`，绑定时间、项目、MCP 权限和 UI 协议 | [CLI](../src/main.rs)、[MCP](../src/mcp.rs)、[工作台](../src/web.rs) |

核心 crate 默认都无 UI、MCP 和模型服务依赖。启用 `memora-context/local-model` 时复用记忆库里的向量和本机配置。浏览器和 GPUI 通过相同的工作台命令读取结果。将来拆出记忆 UI 时，可以保留这套命令，单独移动视图与交互状态。

### 任务上下文

`ContextRequest` 接受任务、UTF-8 字节预算、可选条数上限、文件路径和符号。路径与标识符在记忆正文中按完整词匹配，区分大小写。它们作为额外排序信号，也会随任务交给已启用的本机模型。引擎不打开指定文件，也不解析仓库代码。每次最多传入 64 个提示，每个最多 1,024 字节。

`recall` 只返回选中的有效记忆、超出预算的 ID 和实际字节数。`inspect` 额外返回候选的词项排名、重合词数、文件和符号命中、模型分数及取舍原因。`simulate` 先计算真实结果，随后单独试算勾选的待审候选。评分只在单次请求内复用。MCP 不暴露试算和原始候选列表。

### 历史会话

资料库的「历史会话」和 `memora sessions` 在当前项目已导入的用户、助手消息中查找，包含未采纳的消息。关键词命中优先，`embed --history` 后还可以按向量补充已索引的待审和有效记录。向量服务离线时保留关键词结果。查询按消息出现的位置分页，默认 20 条，最多 100 条。正文相同的消息共享记忆 ID，仍可在不同会话中分别定位。

`memora session <occurrence>` 默认展示命中前 3 条、后 4 条，并补充窗口之外较晚的最后两条，便于核实后续修正。每侧最多 32 条。这里的顺序只涵盖导入且来源仍有效的文本。JSONL 按文件内字节位置排序，OpenCode 按会话 ID 分组后按时间与分片排序。`occurrence` 是当前数据库里的证据行号，适合临时跳转，重建数据库后应重新查询。来源撤回后无法继续打开。MCP 没有历史查询接口，人工批准单条消息仍会使该条正文可供 Agent 召回。

### 代码结构与会话关联

`code-index` 显式索引当前 Git 工作树中已跟踪的 Rust、JS、TS、JSX、TSX 与 Python 文件，包括已跟踪文件的未提交修改。跳过符号链接、超过 1 MiB 的文件和非 UTF-8 源码。按文件内容摘要复用未变记录，变更或移除时在同一事务中删除旧符号与全文记录。代码索引独立于记忆审核，工作台同步不会隐式索引代码。数据库含源码片段和检索词，应按私有资料保护。

Tree-sitter 提取定义、限定名和调用位置。[分块器](../crates/code/src/chunk.rs)按语法边界切分长定义，必要时按行或 Unicode 字符切分，每块正文最多 1,100 字符。首块带相邻注释，后续块带定义首行作为检索前缀。前缀不占用返回的源码行号。首次升级需显式运行 `code-index` 重建当前项目，`--embed` 为各块生成本机向量。

[代码检索](../crates/code/src/search.rs)复用现有索引。[多路召回](../crates/code/src/search/recall.rs)分别取完整定义的前 150 个 FTS5 命中、片段和代码表达式各前 600 个命中，以及按定义取最高相似度的向量结果。片段可以直接引入完整定义排名之外的候选，同一定义在每一路只投一次票。额外检索的表达式包括点号访问、组合标识符、英文相邻词和连写的字节容量，例如 `48MiB` 可以匹配 `48 * 1024 * 1024` 或对应的字节整数。含中文的问题还会查找多个拉丁词在同一片段中的共同出现。容量或共同出现条件命中不超过 32 个定义时，提高该路的权重。问题中的带引号键名和点号访问在片段正文中另做核对。

各路用倒数排名融合。文件按每一路最强的定义汇总证据，再把汇总分的一小部分加回同文件候选，避免文件因定义数量多而反复加分。指定相对文件路径或唯一文件名可直接召回其中的定义。除非问题提到测试、指定文件、精确命中或带有历史引用，测试文件的权重会降低。精确限定名、标识符和可选的历史引用继续参与排序。每个定义只返回一次，`start/end` 指向定义，`snippet_start/snippet_end` 指向片段。历史引用行优先定位片段。已有 v3 索引可直接复用。

[导入提取](../crates/code/src/imports.rs)与定义提取共用一棵语法树。SQLite 的 `code_import` 记录文件级导入的本地名、原名、模块路径、行号和可空的目标文件。新版本首次执行 `code-index` 会重建当前项目的旧索引。后续只重新解析有变更的文件，有文件增删或修改时在同一事务内重连全项目，保留未能解析的显式绑定。大仓库的重连成本仍与调用点总数相关。

[路径解析](../crates/code/src/resolve.rs)只检查同项目已索引路径。Rust 支持常规 `src` 布局、`mod`、`crate/self/super`、分组导入、别名、一层具名转导出和显式导入同一类型的独立 `impl`。JS/TS 支持相对 ESM 具名导入、命名的默认导出、命名空间与目录入口。Python 支持项目根绝对导入、包内相对导入、别名和 `__init__.py`。未模拟编译器和包管理器，宏展开、嵌套作用域、动态派发、跨 crate 包名、路径映射和多层转导出仍可能漏判。Rust 通配导入只记录文件依赖。

`code-deps <项目相对路径>` 返回已解析的 `imports` 和 `imported_by`，同一文件的不同绑定分开列出。未解析的外部包不计入 `linked_imports`。若文件发生变动，查询会跳过过期端点并列在 `stale` 中。中间模块变化需要重新索引。

[调用关系](../crates/code/src/graph.rs)限定在项目和语言内，JS 与 TS 共用候选。先匹配导入的文件、符号和接收者。显式绑定无法定位时不再猜测全局同名定义。无绑定时保留作用域和名称启发式，最高优先级并列时保留调用名并跳过连边。查询已被调用的导入别名也能定位实际定义。每个定义最多记录 1,024 个调用位置，同行同名同接收者合并。

默认从初排前 12 个定义向调用方和被调用方各取最多 8 个邻居。`expanded_from` 标明来源定义、方向和调用行。[反向导入扩展](../crates/code/src/search/importers.rs)从同一批定义出发，查询每个定义最多 16 个已解析的本地导入，每个导入最多检查 32 个包含本地名称的片段，保留最多 8 个不同的使用方。具名导入按本地别名核对，命名空间要求限定访问，例如 `api.Receipt`。跳过裸通配、同名冲突和过期端点。`imported_from` 给出导入文件、导入行、本地名、原名和目标文件。这是基于导入和文本的使用线索，注释或字符串也可能命中，不能据此确认调用。两类扩展都只走一跳，按邻居数平方根衰减，仅保留最强贡献。`--no-expand` 关闭两种排序扩展。返回和扩展前均复核文件摘要，已变更的候选会进入 `stale`，需重新索引。

设计参考了 [CodeGraph 的导入解析](https://github.com/colbymchenry/codegraph/blob/572d22bfbe82602080e457bec655f72e3314f9ef/src/resolution/import-resolver.ts)和 [GitHub Stack Graphs](https://github.com/github/stack-graphs) 的按文件增量分析思路。Memora 在现有 Tree-sitter 和 SQLite 上实现直接依赖，不需要单独运行图服务。索引解析和检索排名分别验证，见[纯代码盲测](../eval/blind/README.md)。

[候选重排序](../crates/context/src/code/rank.rs)由 `code --rerank` 或 `ContextEngine::code_reranked` 显式启用。先完成原有检索，再从前 8 个符号中选出一个提到首位，最后按调用方的 `limit` 截断。`--limit 1` 仍会比较多个候选。模型只能返回已有编号，其余候选和证据原样保留。

按需模式可通过 `code --rerank=auto` 或 `ContextEngine::code_with_rerank_policy` 的 `RerankPolicy::Auto` 开启。混合初排第一名与前 8 项中其余有向量分的候选比较，领先其中最高分至少 0.03 时才允许跳过模型。缺少可比较分数时继续重排。若其余候选有同名实现，也继续重排。比较短名称时去掉 `::` 前的限定名和下划线，忽略 ASCII 大小写。跳过时返回 `confident`、`candidates` 和 `cosine_lead`，差值只表示向量分差。阈值来自 [Memora 开发集](../eval/cost/README.md)，更换向量模型后需要重新验证。

[本机模型客户端](../crates/memory/src/models.rs)向已配置的回环聊天端口提交问题、候选路径、限定名和命中片段，不附加会话正文。启用 `--history` 时历史仍会影响初排。重排序不写入会话或记忆。返回的 `rerank.status` 为 `selected` 时，`original_rank` 是被提到首位的符号原排名，`candidates` 是比较的符号数。命中精确符号、候选不足、检测到敏感内容时分别返回 `exact`、`insufficient`、`sensitive`。服务异常、回复不完整或编号不合法时返回 `unavailable` 并保留原排名。向量服务状态仍由 `semantic` 和 `offline` 表示。

[代码与历史关联](../crates/context/src/code.rs)由 `code --history` 显式开启。仅当消息片段和任务相关，且引用的路径与行号能映射到项目内的定义时，才增加该定义的分数。文件名缩写需要在项目里唯一才能回查子目录。每个引用带有消息位置与行号，可用 `session` 复核。历史行号可能因代码演进而漂移，不能保证仍是同一个符号。代码与会话查询只提供给本地 CLI 和受信任 Rust 宿主，不进入 MCP 的自动召回。

## 采集契约

当前以 `Center::discover(home, archives) -> Inventory` 探测来源，以 `scan(home, archives, now) -> Scan` 返回处理统计与失败列表。每个 `Source` 标明 Agent、路径和格式。解析产出内部 `Record`，包括角色、位置、原始时间、正文和可选类型。新格式先加真实结构的合成样例，再加解析分支。独立进程插件如有需求，可沿用 Source、Record 和 Checkpoint 做版本化协议。

| 来源 | 读取范围 | 归属与限制 |
|---|---|---|
| Codex | `.codex/sessions`，可选 `archived_sessions` 和 `.jsonl.zst` | 先核对首行 cwd，再按 turn_context 更新。取 response_item.message 的用户和助手文本，忽略事件副本和工具输出 |
| Codex 记忆 | `.codex/memories/MEMORY.md` | 按任务组要求单一、精确的 applies_to cwd，排除冲突的 rollout cwd，只读选定知识小节的列表项 |
| Claude Code | `.claude/projects/<slug>` 的顶层 JSONL、memory，项目 CLAUDE.md 与 rules | 会话逐行检查 cwd，忽略侧链、请求快照及非文本块 |
| Qoder | `.qoder/projects/<slug>`、transcript、memory，项目 QODER.md 与 rules | 读取带 cwd 的会话。跳过可能重复的 conversation-history 缓存 |
| Cursor | `.cursor/projects/<slug>/agent-transcripts`、.cursorrules 与 rules | 转录只带角色时使用精确目录名。路径压平可能重名，需由人核对，未读编辑器全局数据库 |
| Pi | `.pi/agent/sessions` | 核对 session.cwd，只取用户和助手消息，跳过思考与工具结果 |
| OpenCode | `.local/share/opencode/opencode.db` | 只读连接，session.directory 精确匹配，按 session、message、part 关联，忽略合成消息和非文本 part |
| 项目 | AGENTS.md、.agents/skills 中的 Markdown | 逐行生成候选，不能保留所有跨行语义。未执行技能脚本 |

默认按目录绝对路径精确隔离。不会按项目名、正文提及、远程仓库 URL 或相邻 worktree 推断项目归属。Cursor 等目录映射具有歧义的来源，未来应加入显式目录确认。个人范围与全局范围需要单独的授权和检索入口，禁止自动放宽查询。

### 进度与恢复

1. 普通或解压后的 JSONL 只处理以换行结束的前缀，位置为解压后字节偏移。尾行暂存于源文件。完整行 JSON 损坏会令该来源本次失败。
2. BLAKE3 摘要相同则跳过。已处理前缀一致时，恢复 cwd，仅解析后缀。截断、重写、Markdown 或 OpenCode 投影变动时，按来源撤下旧证据再写入当前快照。删除文件在复扫时撤下。
3. 每个来源一次事务，证据、正文、FTS 和检查点共同提交。失败保留最近一次成功快照，其他来源继续。失败报告需要处理，当前版本没有在每次召回时重读外部文件。
4. 文件仍按单文件读入内存并复算摘要。OpenCode 重读项目文本投影以捕获原地修改。这里的增量体现在解析与写入。大库下一步按块读取、记录文件身份和块摘要，SQLite 按稳定主键与更新时间复查并周期性对账。
5. Watch 复用 scan。未来 Hook 仅通知来源发生变化，交给同一个扫描入口推进检查点。无需把私有事件透传给 MCP。

## 记忆模型与治理

[SQLite 表定义](../crates/memory/src/schema.sql) 是持久化契约。

| 对象 | 责任 |
|---|---|
| memory | 项目、指纹、六类记忆、正文、可选单值主题、状态、首次观察时间、有效期及替代目标 |
| evidence | Agent、文件、位置、角色、原始事件时间、提取文本摘要、是否仍在快照中。会话通常由文件名标识，OpenCode 用 session 与 part ID |
| support | 人工摘要到一条或多条原始观察的引用。避免摘要互相引用 |
| checkpoint | 每个项目、Agent、来源的摘要、偏移与最后 cwd |
| audit | 提议、批准、拒绝、撤回、替代事件及执行者和记录时间 |
| terms | FTS5 派生索引。清空后可以由正文重建 |

`Kind` 分为 episodic、semantic、procedural、decision、preference、constraint。会话用有限关键词分类，原始文本仍需审核。相同项目、来源类别、正文与属性的提议按指纹复用 ID，多条证据独立保存。相近表达和不同条件不能靠字面去重解决。

- 扫描或写入产生 pending。人可以拒绝、直接批准，或用 distill 写一个新的候选。审核发生在本机工作台或 CLI。
- 一个主题表达一个可替代属性。已存在 active 值时，必须指向当前 ID。批准替代项的事务同时关闭旧项有效期并激活新项。审核旧提案时再次核对当前版本。无 topic 的自然语言冲突仍靠人判断。
- 失去所有直接证据的导入记录显示 stale。摘要任一支持项失去全部证据或被拒绝、撤回、替代时，摘要也停止召回。来源恢复时会重新按证据判断，永久停止使用应主动撤回。
- `observed_at` 指首次入库，`valid_from` 指批准时刻，`valid_until` 为开区间上界。审核历史保留。当前支持查询现在的状态，完整双时间历史回放需要记录每次来源上线、下线的时间区间。

## MCP 与 Context Lab

项目由启动参数绑定，工具不接收项目路径。写入返回候选 ID。错误通过 MCP 工具错误返回。可信本地调用方可以通过 CLI 查看完整来源。

| 方法 | 输入 | 结果 |
|---|---|---|
| memory.list | limit | 已批准的当前记录，最多 50 条 |
| memory.search | query、limit | 按 BM25 排序的当前记录 |
| memory.recall | task，可选 budget、files、symbols | text、selected、over_budget、bytes |
| memory.explain | id | 当前记录及去重后的 Agent 标签，不返回源路径字段 |
| memory.store | kind、content，可选 topic、valid_until | 新建或复用候选 |
| memory.update | id、content | 保留原类型、主题和失效时间的修订候选 |
| memory.supersede | replaces、kind、content，可选 topic、valid_until | 显式替代候选，不会自行生效 |

[retrieval.rs](../crates/context/src/retrieval.rs) 供 MCP recall、上下文试算与本机项目问答共用。召回结合 FTS5、中文双字与英文词项、核对阶段生成的双语检索词和显式反馈。检索词保存在 recall_hint，仅用于排名，不作为证据或输出。[embedding.rs](../crates/memory/src/embedding.rs) 按模型和内容摘要复用 SQLite 中的 1024 维归一化向量。每条取前 640 个字符，每批 8 条。查询时对范围内向量计算余弦相似度，门槛为 0.44，最多补入 64 个语义候选。当前待审摘要和已生效摘要可以在 0.40 以上单独竞争 4 个位置，与相似度至少 0.44 的前 4 个向量近邻合并去重。保留混合初排前三，随后优先排列上述语义候选，再按原顺序填满重排池。项目资料库按语义候选顺序筛选，Context Lab 的实际注入和 Agent 召回只在已生效记录中分配候选位。向量查询使用本机 IPv4 回环地址，默认端口 18885，超时或响应异常时回退到词项检索。项目问答默认最多附加 8 条、6,000 字节。全局问答只有在显式选择个人收藏时才会附上已收藏且仍有效的摘要。

[rerank.rs](../crates/context/src/rerank.rs) 在初排后用 BGE 对问题和候选正文联合打分。按每批 8 条请求固定回环端口 18886，问题取前 256 个字符，正文取前 480 个字符。对于含拉丁字母、不超过 8 个空白分词的 ASCII 查询，只在送入重排模型的临时副本末尾追加双语检索词，仍按 480 字符截断。分数是 llama.cpp 返回的原始 logit，不能当作正确率。低于 -2 的候选淘汰，第一名低于 0 时只取一条，否则保留与最高分相差不超过 1 的前三条。切换模型或使用输出概率的服务时需要重新校准。

对于包含超过 8 个带 ASCII 字母的空白分词的问题，BGE 先给原文打分，再给候选中可用的英文译文打分。每个 ID 取较高的原始分数后统一筛选。翻译不参加初排，也不单独占用返回位置。第二次模型请求失败时保留原文分数。查询不调用翻译模型。

`embed --english` 由本机整理模型翻译当前待审与已生效的中文摘要，按记录 ID 和原文 BLAKE3 摘要增量维护 `english_summary`。重排只读取原文摘要仍一致的译文。展示、审核、证据和 Agent 上下文都使用原文。

Context Lab 先单独计算可注入记忆，再针对人工试算的候选重排。两次计算在同一请求内复用重叠条目的分数，待审批内容不参与实际注入的竞争。评估时分别检查目标摘要在第一名和前三名的命中率、返回条目的相关比例、无答案问题误命中和请求时延。目标命中与内容相关性应分开报告，因为原始证据也可能答对同一个问题。

全文查询对空白分隔的短语做 OR，汉字按单字建索引、短语连续匹配。项目与有效状态在取前 100 项前过滤。按 UTF-8 字节预算整条装入，计入 ID 与换行，跳过过长项。空结果允许返回空上下文。预算不能换算成精确模型 token。MCP 只返回获准共享的数据，本地实验室允许试算待审项，其他历史状态可在资料库查看。

## 项目记忆

[reflection.rs](../crates/memory/src/reflection.rs) 通过 `local-model` 特性启用。整理只取当前项目内仍有原始证据的待定或有效观察。去掉会话包装，按长度和角色过滤，合并忽略大小写与空白差异的重复文本。超过 1,800 字的节选保留首尾各 900 字，每批约 13,500 个字符。分批提取的候选必须引用本批真实 ID，跨批归并只允许选择候选 ID。模型再对照原话筛选证据。任一方缺乏支持的冲突不会变成单方建议。这个流程无法保证语义正确或覆盖全部记录。

[decisions.rs](../crates/memory/src/reflection/decisions.rs) 以两侧原始证据的集合匹配历史分歧，允许顺序和文字改变。同一组材料可能涉及多个决定，匹配仍有误判风险。核对时把最近 48 条有效摘要作为对照，单条截取 240 字。明确矛盾的建议带上同一主题和替代目标，审核通过时在一个事务中关闭旧版本并启用新版本。对话提出的待审修改保留独立排序位置。

按节选、重复映射、模型标识和整理规则计算整轮指纹。输入不变时直接复用现有决定，保留审核记录。输入变化时按项目和完整模型请求的摘要缓存响应，模型别名相同而权重变更时可复用旧缓存。结果用一次事务写入 `brief_run`、`brief_item` 和普通的 `memory`、`support`。相同内容和来源沿用旧 ID。采纳、归档、修改、冲突选择均由本机人操作。模型无工具，无法修改审核状态。后台整理使用单独连接，工作台仍可查阅前次结果。

参考实现包括 Aletheia 的并排对照、Memorix 的跨记录合并以及 memhub 的历史展开。这里将原始队列放到资料库，默认阅读摘要，分歧双方的原话直接展开。

## 工作台与 Context Lab

`web` 特性把工作台的 HTML、CSS 和脚本编入二进制，运行时不需要 Node、CDN 或外部模型。`desktop/` 是独立的 macOS 桌面入口。GPUI 负责窗口、标题栏、系统模糊背景、工作台页面，以及在外部浏览器打开的操作。原生页面与浏览器使用同一套文案和本机 API。液态玻璃风格由半透明叠层、背景模糊、边缘高光、指针光斑和动态轨迹组成，支持深浅外观与减少动态效果。原生面板构建使用 Pero 的主题与 GPUI Kit 补丁，不启动 Pero Host。

本机工作台绑定一个数据库和回环端口。`workspace` 以规范化目录保存项目和最近打开次序。全局查询通过独立的只读操作访问该数据库。每个标签页独立选择项目，切换时清空原项目的选择、编辑和试算状态。扫描与整理进度按项目分开。MCP 不提供目录切换、全局读取或扫描能力。每次启动生成内存密钥，入口脚本从 URL 片段读取密钥，移除片段并在该标签页的 sessionStorage 中保留。数据请求使用同源 POST、会话头和 Origin 校验。正文按文本渲染，页面不加载远程资源。这个入口属于本机审核人，禁止配置为 Agent 工具或对外代理。

| 操作 | 数据与边界 |
|---|---|
| projects / open_folder / browse | 读取项目列表、登记目录和跨项目搜索 |
| scan | 后台导入当前项目的可归属记录，不运行模型 |
| brief / consolidate / progress | 读取项目建议、启动本机整理、查询批次和错误 |
| adopt / revise | 原子采纳普通摘要，或用相同出处生成修改稿并采纳 |
| inbox | 每页 40 条，按状态、类型、来源及全文交叉过滤。优先展示提炼摘要与带主题的候选，其余按类型交错。列表只给出正文摘录 |
| detail | 当前项目下的完整记忆、来源定位、支持关系、版本和审核历史 |
| distill / review | 直接调用 Center 的提炼与审核事务。确认采纳前检查整段正文是否适合给 Agent 使用 |
| lab | 使用 MCP 的有效项检索和 Context::assemble，另外读取最多 100 条跨状态命中作为诊断样本。试算将勾选的待审样本临时纳入相关性排序，仍只对前 100 项分配预算。它不会执行冲突覆盖或版本替代，也不改变可见性 |

## 完整产品的下一步设计

以下是待实现范围。先验证可追溯性和许可，再扩大自动化程度。

| 工作台页面 | 数据与操作 | 验收 |
|---|---|---|
| Overview | 按来源、类型、有效状态和日期汇总，分开计量观察与去重后的记忆 | 可下钻到形成汇总的记录 |
| Explorer | 搜索、时间线、观察到摘要及替代关系、文件定位 | 从任一结论回到原始位置与摘要指纹 |
| Sources | 最近成功扫描、错误、积压、显式项目绑定与重新扫描 | 单个来源失败不显示全局成功 |


1. **采集补全**。为 Git 增加 commit 与 blob 锚点，文档记录标题层级、条件和区间。变更触发待复查，不凭文件变化判定事实错误。为敏感数据加入来源选择、预览和可验证的删除流程。
2. **知识整理**。同一范围内先按主题与字面相似度聚类。可选本地 embedding 按模型版本建立可删除的派生索引，和 FTS 排名融合。离线抽取只产出包含来源 ID、适用条件、有效期、置信依据的候选。冲突检测单独处理否定、数量和版本。重复成功经验可生成为 Skill 草稿，要求人检查操作步骤与成功证据。
3. **质量验证**。固定合成多语言语料、候选数与预算，对比 FTS、向量、混合召回的 Recall@K、错误注入、无答案误命中、延迟与磁盘成本。跨项目、未批准、撤销、过期内容的注入数必须为零。无收益时保持现有检索。
4. **分享与同步**。分开本地原文与分享版本。先显式预览并导出选定已批准摘要，默认剔除路径、会话标识、正文中的秘密与原始观察。每个导出项分配跨设备稳定 ID、版本摘要、前序摘要和撤回事件。接收方显式映射项目，导入为待审，分叉进入冲突队列。可选用 Git 或 SSH 传输筛选后的文件，禁止同步 SQLite 和 WAL。撤回不能收回已泄露的副本。
5. **多人协作**。由受信任宿主绑定用户、设备和项目，按读、写候选、审核、导出分配能力，每次操作复核授权。当前 Agent 标签只做追踪。团队同步和个人全局记忆在实现身份与撤销之前保持关闭。

## ChatDock 和 ACP

`src/web/chat_dock.rs` 移植自 Pero 的 `crates/pero-ui/src/chat_dock.rs`。Rust 维护收起、输入、浮窗、侧栏与全屏之间的转换。浏览器使用 `web/chat.js`。桌面由 `desktop/src/native.rs` 在工作台旁挂载 Pero ChatPanel，绑定 HostCommand 和 HostEvent。`src/web/native.rs` 只接受本机 Agent，按会话复用 ACP 进程，使用只读连接解析引用，正文不会随跳转传入 URL。

`src/web/agents.rs` 只发现已安装的候选命令，首次提问时按所选模式启动进程。`src/web/chat.rs` 使用 agent-client-protocol SDK 建立会话、接收增量消息和取消生成。工作台按项目和 Agent 隔离对话。[context.rs](../src/web/context.rs) 在宿主侧按用户选择组装资料，ACP 进程只收到选定文本。仅本机模式允许自动召回和显式引用。saved_chat 按项目与 Agent 保存用户手动选择的会话快照。恢复对话时新建 ACP 会话，不依赖供应商会话恢复。外部命令的文件及网络访问由命令本身控制。

执行 `cargo build && python3 scripts/check_acp.py` 可在临时数据库上用测试进程检查 stdio 多轮对话、增量消息、拒绝授权与附件隔离。真实推理另需启动本地模型并选择「OpenCode · 本机」。
