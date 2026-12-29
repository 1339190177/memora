# 从 Markdown 追踪到代码与数据

当文档说“退款前检查资格”时，可以先找到这条规则所在的章节，沿引用定位校验函数，再顺着调用和静态 SQL 找到写入目标。每一跳都可以回到文件与行号，查看直接证据、推断方式和审核状态。

## 运行第一个查询

在 Memora 源码根目录运行。只需 Git、当前工作树和带 CLI 的 Memora，默认不启动模型或图服务。

```sh
cargo build --locked --release --bin memora
export PATH="$PWD/target/release:$PATH"
memora graph build --format graphify --output graph.json
memora graph query --seed 'README.md#architecture' --depth 2 --direction out
memora graph path 'README.md#architecture' 'crates/memory/src/store.rs::MemoryStore::connection' \
  --relation REFERENCES,CALLS --weighted --html path.html --with-source
memora graph chain 'src/lib.rs::Center::open' 'crates/memory/src/store.rs::MemoryStore::connection'
memora graph communities --algorithm leiden --limit 5
```

用浏览器打开 `path.html`。在本项目中，README 的 Architecture 章节提到 `MemoraService::open`，其中调用了 `MemoryStore::connection`。第一跳是文档引用，第二跳是代码调用。点击任意一跳可核对位置。导出后即使文件继续变化，离线页面也只显示生成时的快照。

切换项目时，把 `--project /path/to/checkout` 放在 `graph` 前面。每次查询会自动刷新当前工作树，无需手动重建或先导出 JSON。索引只使用 Git 跟踪的可见文件，包括已跟踪文件的未提交改动。

## 实现计划与代码落点

按引用分析中的主流程分四步实现。对照基线为 Graphify v8 的[文档引用解析](https://github.com/Graphify-Labs/graphify/blob/2229fd5871a460d383406b889fe3ba1f7108a418/graphify/markdown_resolution.py)、[实体去重](https://github.com/Graphify-Labs/graphify/blob/2229fd5871a460d383406b889fe3ba1f7108a418/graphify/dedup.py)和[图查询](https://github.com/Graphify-Labs/graphify/blob/2229fd5871a460d383406b889fe3ba1f7108a418/graphify/serve.py)。Memora 运行时使用 Rust 和现有 SQLite 索引，Python 只用于可选的对照评测。

| 步骤 | 交付与验证 | 实现 |
|---|---|---|
| 1. 结构提取 | 全量符号、关系、文档章节和行号。测试同名、移动、删除、忽略和跨项目隔离 | [索引投影](../crates/runtime/src/graph/evidence/load.rs)、[Markdown](../crates/runtime/src/graph/evidence/markdown.rs) |
| 2. 实体和关系 | 在全项目定义可见后解析引用，归一术语、重映射关系、关联有效的 Domain IR。可选模型关系经过逐条审核 | [引用和消歧](../crates/runtime/src/graph/evidence/resolve.rs)、[模型候选](../crates/runtime/src/graph/evidence/semantic.rs) |
| 3. 联合查询 | 文档、代码、测试、表之间的 BFS、DFS、最短路径、置信度加权路径与调用链。小图穷举交叉检查 | [遍历和路径](../crates/runtime/src/graph/evidence/search.rs)、[算法测试](../crates/runtime/src/graph/evidence/tests.rs) |
| 4. 分析和交付 | 流程超边、社区、跨社区关系、原生与 Graphify JSON、离线视图、受限 MCP。验证真实仓库和原版加载器 | [社区](../crates/runtime/src/graph/evidence/analysis.rs)、[导出](../crates/runtime/src/graph/evidence/export.rs)、[CLI](../src/graph_cli.rs)、[MCP](../src/mcp/graph.rs)、[验收记录](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/graph/evidence.md) |

```mermaid
flowchart TD
    Code[代码、SQL、配置] --> AST[现有 Tree-sitter 索引与静态事实]
    Docs[Markdown] --> Parse[CommonMark 结构、术语和显式引用]
    Docs -.显式启用.-> Model[本机模型抽取同一行中的关系]
    Model --> Review[本地审核与版本校验]
    AST --> Bind[全项目符号解析、实体消歧与边重映射]
    Parse --> Bind
    Bind --> G[项目内有向多重图]
    Review --> G
    IR[当前有效且已批准的 Domain IR] --> G
    G --> Search[多跳子图、最短路径、调用链]
    G --> Analysis[社区、枢纽和跨社区关系]
    G --> Export[原生或 Graphify JSON]
    Search --> View[离线 HTML 与逐跳证据]
```

### 输入与身份

- 复用 `memora-code` 的语言、SQL 和配置支持范围。投影文件、稳定符号 ID、包含、导入、调用、类型、字段、数据流、测试和已识别的资源关系。代码语言覆盖可查 `memora code capabilities`。未解析的调用单独计数，不制造被调用函数。
- 解析 `.md`、`.markdown`、`.mdx`、`.qmd` 与纯文本 `.skill`，扩展名大小写不敏感。只解析 Markdown 结构，不执行 MDX 或 Quarto。忽略代码块、元数据块、图片、HTML 块与外部 URL。跳过不可见、非普通文件、非 UTF-8、含 NUL 或大于 1 MiB 的文件。命中敏感标记的文档排除在此图之外。
- 识别文档、标题层级、重复标题、显式锚点、ADR、流程、编号步骤与包含约束词的列表项。支持 `[[术语]]`、`**术语**：定义` 和 `## 概念：退款`。Wiki 引用优先查文件和唯一标题。
- 符号沿用 `compound-v1`。文档使用 `doc:路径`，标题使用 `section:路径#锚点`，规则和步骤使用文件与行号。术语按大小写、空格、连字符和下划线归一。只对长度至少 16 个字符的多词术语，用字符三元组、MinHash 和 LSH 查候选。双方唯一匹配、仅相邻字母互换且 Jaro-Winkler 至少 0.97 时才合并，保留别名和证据位置。代码符号从不模糊合并。
- 已有 Domain IR 中有效的代码节点按稳定 ID 和文件摘要合并，文档主张绑定到仍匹配的章节。可以单独执行 `knowledge build` 维护原有知识数据。新图不启动旧文档提取流程，不读取 PDF、图片或 Office 文件。原有命令的输入范围保持不变。

### 明确写出一条关系

```markdown
# 退款政策

发起退款前必须核对[退款资格](eligibility.md#退款资格)。

## 退款流程

1. 校验 `src/ledger.rs::Ledger::validate_refund`。
2. 登记 `src/ledger.rs::store_refund`。

[[退款授权]] 依赖 [[身份核验]]。
`src/ledger.rs::Ledger::validate_refund` 实现 [[退款授权]]。
```

文件链接按文档目录解析，支持百分号编码、标题锚点、`#L10-L14` 和 `src/file.rs:10-14`。行区间绑定到覆盖整个范围的最小唯一定义。行内代码支持 `路径::类型::方法`、`类型.方法` 和唯一的 `函数名()`。普通小写函数名需要同节或父节的独立文件证据，裸方法名需要所属类型上下文。重名且无法消歧时保留诊断，改用路径和限定名即可消除歧义。

整行的双端声明可表达 `REQUIRES`、`DEPENDS_ON`、`IMPLEMENTS`、`PART_OF`、`RATIONALE_FOR` 和 `SHARES_DATA_WITH`。否定、条件和附加从句不会生成这类声明。正文中的代码引用只产生 `REFERENCES`。文档声明的“实现”仅说明文档这样描述，核实运行行为仍需源码、测试或实际运行结果。

从已有 Rust 静态操作事实中可识别业务代码里字面 SQL 的 `READS` 与 `WRITES`。匹配到唯一的 `CREATE TABLE` 定义时，`table:表名` 作为该符号的别名，置信度 0.95。缺少唯一表定义时保留逻辑表。测试到实现使用 `TESTS` 关系，测试代码中的 SQL 不作为业务读写证据。动态 SQL、运行时选库和真实事务结果需要另外核对。

## 选择查询方式

| 目标 | 命令和约束 |
|---|---|
| 探索问题 | `memora graph query "退款资格在哪里校验"`。先试精确匹配，再用中英文词项、逆文档频率、覆盖率和标签长度选最多 3 个起点。在索引文件大小限制内检索完整章节正文，按独立词项数做 BM25 长度校正，标题与路径分别加权。默认 BFS、双向、3 跳 |
| 使用已有检索结果 | 重复 `--seed ID`，最多 12 个。显式起点优先，可接外部检索器。`--dfs` 切换深度优先，`--depth` 最大 12 |
| 解释关联 | `memora graph path 退款政策 table:refund_log --relation REFERENCES,CALLS,WRITES`。默认沿原方向找最少跳数，最多 8 跳，可设到 32 |
| 追溯影响 | `memora graph path table:refund_log 退款政策 --direction in`。`--undirected` 等价于 `--direction both`。原始边方向保留，逆向的步骤带 `reversed: true` |
| 只看调用 | `memora graph chain Ledger::validate_refund store_refund`。只接受两端都是符号，沿 `CALLS` 和 `ASYNC_CALLS` 正向搜索。默认 12 跳，最大 32 |
| 观察模块结构 | `memora graph communities --algorithm louvain --resolution 1 --members`。默认 Leiden，按置信度构建无向加权视图，固定随机种子 42。报告模块度、社区、枢纽、带原始方向的跨社区边 |

`query` 和 `path` 可用 `--relation` 传入逗号分隔的关系名。`--min-confidence` 在遍历前逐边过滤。`path` 和 `chain` 只接受稳定 ID、唯一路径、带文件路径的限定名或唯一别名。歧义错误最多列出 8 个候选。方向、深度上限、实际跳数、访问状态数、最低置信度与最弱来源级别随结果返回。

- 子图按节点数和紧凑 JSON 字节数控制大小。CLI 默认 32 个节点和 32768 字节，MCP 默认 24 个节点和 16384 字节，最大 256 个节点和 262144 字节。为新节点预留一条证据边，再补充已选节点之间的其他关系。受限时检查 `truncated` 和 `skipped_hubs`。
- 过滤后的不同邻居数量同时达到 P99 和 50 时，默认不再展开该中间节点。同一处调用者对一个函数的重复调用不会把它变成枢纽。显式起点仍可展开，`--expand-hubs` 可取消中间节点限制。路径搜索不使用这条裁剪规则。
- 路径搜索在 `(实体, 已用跳数)` 上运行 Dijkstra。普通模式边成本为 1，同成本优先最低置信度较高的路径。`--weighted` 的单边成本为 `1 - 3 × ln(max(置信度, 0.000001)) + 额外成本`。包含和导入加 0.75，相似或概念关联加 1。成本是可解释的启发式，不代表概率。
- 例如，直达边置信度为 0.3，三跳路径各边置信度为 0.85、0.75、1.0。按跳数选直达边，按加权成本可选最低置信度 0.75 的路径。加权结果允许更多跳数。
- `not_found` 表示按当前方向和过滤条件没有找到连接。`depth_limit` 和 `search_limit` 分别表示深度和 200000 个搜索状态的上限，无法据此断言实体不连通。
- 超边记录同一流程的步骤和参与实体。它们不会自动生成两两调用，也不会缩短路径。子图只有在所有成员都入选时才返回该组。社区是结构线索，需要结合源码和领域知识判断业务含义。

## 可选的本机语义提取

只有 `graph build --llm-port` 会请求模型。使用你信任的本机回环服务，需要支持 `/v1/models`、`/v1/chat/completions` 和 JSON Schema 结构化输出。下面以本机已安装的模型为例，模型名应与服务返回的 ID 一致。

```sh
memora graph build --llm-port 11434 --model llama3.1:8b --scope docs --limit 5
memora graph proposals
memora graph path RefundService 'Refund Policy' --relation IMPLEMENTS --candidates
memora graph review "$PROPOSAL_ID" approve
memora graph path RefundService 'Refund Policy' --relation IMPLEMENTS
memora graph review "$PROPOSAL_ID" revoke
```

`PROPOSAL_ID` 取自 `graph proposals` 输出。`--scope` 限制发给模型的项目相对目录或单个文件，结构图仍覆盖当前项目。每批最多 48 个非空文本片段，正文合计最多 6000 字节，最多接收 16 条关系。行内代码保留原文件行号。超长行按 UTF-8 字符边界拆分，`model.split_lines` 记录拆分的原文行数。跨片段的关系可能漏掉，不能把两段引文拼成一条证据。

`--limit` 限制本次新请求次数，范围 1 至 256。`model.truncated` 表示仍有批次待处理，普通重跑会复用已完成批次。`errors` 记录请求和解析失败，`rejected` 统计未通过原文校验或超出数量限制的关系。`unbound` 统计已有原文依据、暂时无法绑定到两个不同实体的关系。消除重名后再次运行带模型参数的建图命令，即可使用缓存重新绑定并提交待审，无需再次生成。

`--refresh-model` 重新请求指定范围内的批次。每个成功批次只替换同一模型、同一输入的候选集合。若模型成功返回空数组，原批次独有的待审关系会从 `graph proposals` 和 `--candidates` 中消失。失败或尚未处理的批次保留原候选。历史审核决定保留，已审核的关系仍需通过当前文件和实体版本校验。

主语、宾语和非空理由必须来自同一行可见文本，行号有效且关系在允许列表中。模型不能写入调用、字段访问或 SQL 访问。可匹配的实体复用真实 ID，未绑定的普通术语可以成为概念。理由单独保留为 `rationale`。语义关系置信度 0.75，概念关联与语义相似为 0.4。即便获批也保留推断来源。

`pending` 可通过 `approve` 或 `reject` 审核，已批准关系可 `revoke`，已拒绝或撤销的关系需先 `reopen` 才能再审。`--candidates` 只在本地的 `query`、`path` 和 `export` 额外显示待审候选。已拒绝、已撤销或失效的关系不参与遍历。文档版本、模型、证据或绑定目标变化后，旧批准不会自动转移。新出现的同名符号也会触发重新消歧。

## 持久化、导出与权限

- 文件、符号和关系仍由原索引管理。`graph_markdown` 以项目、路径、摘要与解析器版本复用语法树摘要，命中缓存也要重新解析引用目标。读图结束后才用当前摘要写回缓存。`graph_model_batch` 缓存通过原文校验的关系，`graph_model_binding` 记录每批对应的候选，`graph_proposal` 和 `knowledge_review` 保留版本化候选与审核记录。
- `graph build` 输出规模、分类计数、解析与复用数、歧义、未解析引用和调用。`coverage.diagnostics` 最多返回 64 处，各带最多 8 个候选。未命中可能来自文档示例、外部名称或不支持的语法，不能直接折算为错误率。
- `graph export --output graph.json` 输出 `memora.evidence-graph/v1` 有向多重图，包含 `nodes`、`links` 和 `hyperedges`。`--format graphify` 输出 Graphify v8 可加载的节点链接格式，包括社区 ID、并行边键、小写关系名和 `confidence_score`。原有 `provenance` 保留。只有直接提取且置信度为 1 的边映射为 `EXTRACTED`，歧义边为 `AMBIGUOUS`，其余为 `INFERRED`。
- `query`、`path`、`chain` 可额外传 `--html FILE`。页面不加载网络资源，包含当前结果的标签、路径和证据元数据。`--with-source` 另嵌入最多 2048 个证据位置的当前行，每行最多 1024 字节。输出前重新检查文件可见性、摘要和敏感标记。敏感标记检测有局限，导出文件和本机数据库仍需按项目资料管理。
- `memora mcp --code` 启用 `graph.build`、`graph.query`、`graph.path`、`graph.chain` 和 `graph.communities`。可通过 `tool.search` 发现，`--tool-group graph` 在此模式下同时固定四个查询工具。未启用代码权限和 `--code-only` 模式均不注册这五个工具。MCP 不提供模型执行、审核、导出或候选遍历。
- `graph backfill` 和 `graph traverse` 仍管理记忆、决策、会话、检查点和跨仓库关系。`code path` 和 `code architecture` 面向 Git 修订。本文中的证据图限定为当前项目工作树，JSON 是可移交快照，CLI 查询直接使用当前索引。
