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

[domain.rs](../src/domain.rs) 定义类型、审核转换、关键词和预算。[collect.rs](../src/collect.rs) 负责源格式、游标与增量写入。[store.rs](../src/store.rs) 持有事务和统一可见性查询。[main.rs](../src/main.rs) 与 [mcp.rs](../src/mcp.rs) 注入时间、绑定项目、映射命令。库不依赖任何宿主或模型运行时。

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

[SQLite 表定义](../src/schema.sql) 是持久化契约。

| 对象 | 责任 |
|---|---|
| memory | 项目、指纹、六类记忆、正文、可选单值主题、状态、首次观察时间、有效期及替代目标 |
| evidence | Agent、文件、位置、角色、原始事件时间、提取文本摘要、是否仍在快照中。会话通常由文件名标识，OpenCode 用 session 与 part ID |
| support | 人工摘要到一条或多条原始观察的引用。避免摘要互相引用 |
| checkpoint | 每个项目、Agent、来源的摘要、偏移与最后 cwd |
| audit | 提议、批准、拒绝、撤回、替代事件及执行者和记录时间 |
| terms | FTS5 派生索引。清空后可以由正文重建 |

`Kind` 分为 episodic、semantic、procedural、decision、preference、constraint。会话用有限关键词分类，原始文本仍需审核。相同项目、来源类别、正文与属性的提议按指纹复用 ID，多条证据独立保存。相近表达和不同条件不能靠字面去重解决。

- 扫描或写入产生 pending。人可以拒绝、直接批准，或用 distill 写一个新的候选。审核发生在本机 CLI。
- 一个主题表达一个可替代属性。已存在 active 值时，必须指向当前 ID。批准替代项的事务同时关闭旧项有效期并激活新项。审核旧提案时再次核对当前版本。无 topic 的自然语言冲突仍靠人判断。
- 失去所有直接证据的导入记录显示 stale。摘要任一支持项失去全部证据或被拒绝、撤回、替代时，摘要也停止召回。来源恢复时会重新按证据判断，永久停止使用应主动撤回。
- `observed_at` 指首次入库，`valid_from` 指批准时刻，`valid_until` 为开区间上界。审核历史保留。当前支持查询现在的状态，完整双时间历史回放需要记录每次来源上线、下线的时间区间。

## MCP 与 Context Lab

项目由启动参数绑定，工具不接收项目路径。写入返回候选 ID。错误通过 MCP 工具错误返回。可信本地调用方可以通过 CLI 查看完整来源。

| 方法 | 输入 | 结果 |
|---|---|---|
| memory.list | limit | 已批准的当前记录，最多 50 条 |
| memory.search | query、limit | 按 BM25 排序的当前记录 |
| memory.recall | task、budget | text、selected、over_budget、bytes |
| memory.explain | id | 当前记录及去重后的 Agent 标签，不返回源路径字段 |
| memory.store | kind、content，可选 topic、valid_until | 新建或复用候选 |
| memory.update | id、content | 保留原类型、主题和失效时间的修订候选 |
| memory.supersede | replaces、kind、content，可选 topic、valid_until | 显式替代候选，不会自行生效 |

查询对空白分隔的短语做 OR，汉字按单字建索引、短语连续匹配。项目与有效状态在取前 100 项前过滤。按 UTF-8 字节预算整条装入，计入 ID 与换行，跳过过长项。空结果允许返回空上下文。预算不能换算成精确模型 token。MCP 只返回获准共享的数据，受信任的本地实验室同时展示匹配到的待审、失效、被拒绝及其他历史项。

## Review Inbox 与 Context Lab

`web` 特性把工作台的 HTML、CSS 和脚本编入二进制，运行时不需要 Node、CDN 或外部模型。`desktop/` 是独立的 macOS 桌面入口。参考 Pero 的 GPUI Kit 与 WKWebView 组合，GPUI 负责窗口、标题栏、系统模糊背景及在外部浏览器打开的操作。WebView 与浏览器使用同一页面。液态玻璃风格由半透明叠层、背景模糊、边缘高光、指针光斑和动态轨迹组成，支持深浅外观与减少动态效果。未依赖宿主工程、未使用 NSGlassEffectView。

服务绑定单个项目和回环端口。每次启动生成内存密钥，入口脚本从 URL 片段读取密钥，移除片段并在该标签页的 sessionStorage 中保留。数据请求使用同源 POST、会话头和 Origin 校验。正文按文本渲染，页面不加载远程资源。这个入口属于本机审核人，禁止配置为 Agent 工具或对外代理。

| 操作 | 数据与边界 |
|---|---|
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
