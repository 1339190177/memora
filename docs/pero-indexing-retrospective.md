# 从 Auggie 的进度条到 Memora 的本地索引

这次实验从一个问题开始。Auggie 打开 Pero 后，几秒钟就能看到索引进度。为什么同一台 M4 Max 上，Memora 要等二十多分钟？

我们先把“快”拆成四个时间点，分别测第一次能找到一行代码、第一次返回正确的符号、第一次能混合检索，以及预定向量全部写完。随后又加了两个会影响日常使用的场景，打开同仓库的第二棵工作树，以及一边建库一边连续提问。**最大的冷启动收益来自先算什么，最大的增量收益来自少做什么。**

| 用户正在做什么 | 最后一轮配对实测 | 设计决定 |
| --- | --- | --- |
| 刚打开项目，已知标识符 | 首次命中行 P50 为 97.8 ms | 允许先返回字面行，显式标记结果类型 |
| 找定义、调用者或实现 | 结构可搜 P50 为 4.42 s，混合可搜为 5.19 s | CPU 先建符号、词项和关系，向量按已覆盖比例参与 |
| 等待后台建库 | 仅带探针时 96.79 s，持续查询时平均 111.56 s | 默认生成全部摘要，正文向量按需补齐 |
| 打开关联工作树 | 就绪 P50 从 5.04 s 降至 3.69 s | 共享解析、全文文档、位置段和向量，单独绑定路径和图 |
| 修改 33 个文件 | 自动更新 P50 从 5.87 s 降至 2.79 s | 补齐调用关系外键索引，复用不变的正文位置段 |
| 建库中提问 | 最终 P50 / P95 从 126.56 / 207.27 降至 112.69 / 189.01 ms | 中文双路复用校验。首屏 P95 同时从 122.27 增至 129.05 ms |

以上取自 [最后一轮工作台对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/README.md)。它比较 `fbc6ec1` 和 `0fe04d0`，两边都已有中文双路和自适应调度。下文沿实验顺序记录更早的选择，各轮的基线不同，百分比不能连乘。整合到新运行时后的验证单列在末尾。

## 1. 先查清 Auggie 在复用什么

固定 [Pero 提交 bab5d83](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770)，隔离 Auggie 客户端缓存，改变路径和 Git 历史来分开观察文件命中与 Git 基线命中。表中是工作区索引日志开始到工作区完成的时间，每种条件一次。

| 条件 | Git 跳过 | 文件首轮命中 | 新上传 | 完成 |
| --- | ---: | ---: | ---: | ---: |
| 原提交，首次观察 | 0 | 4,358 | 1,549 | 121.29 s |
| 文件内容不变，统一加随机目录前缀 | 0 | 0 | 5,907 | 139.06 s |
| 原路径和内容，换 Git 历史 | 0 | 5,907 | 0 | 6.83 s |
| 已登记提交，新克隆，客户端缓存为空 | 5,907 | 0 | 0 | 3.08 s |
| 已登记提交，原目录重开 | 5,907 | 0 | 0 | 3.12 s |

第一轮第 7.18 秒进度已达 73%，第 48.51 秒显示 99%，最后 32 个文件又等了约 72 秒。清掉客户端缓存仍可能命中服务端状态。随机前缀只证明**文件标识**首轮零命中，无法确认服务端是否复用了片段或向量。

当时获准的两次 MCP 检索只问了 `AppChatScope`。从启动 MCP 进程到返回，独立随机前缀工作区用了 139.96 s，已登记提交用了 9.36 s。两次首文件都正确，且都等到了工作区就绪。交互式 CLI 的进度时间、MCP 进程启动时间和 Memora 的本地查询时间有不同起点。工作区文件范围也不同，不能据此给两套产品排一个总体速度名次。[原始实验与限制](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/README.md) · [CLI 计时](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/auggie.tsv) · [两次 MCP 记录](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/mcp.tsv)

### ripgrep、Tree-sitter 与忽略规则

- 在本机 Auggie 安装包里观察到 grep 工具调用 `rg`，索引 worker 则负责文件发现、过滤、摘要、缺失检查、上传和确认。现有证据不足以确定它的服务端使用哪种语法树或图算法。
- 单独运行 ripgrep，查 `AppChatScope` 的中位数为 76.83 ms，有 56 行匹配。已知声明写法时，查 `pub struct AppChatScope` 只剩 1 行。同期已建库的 Memora 词项查询中位数为 92.49 ms，11 次都把 Rust 定义排第一。早期混合查询曾把同名的生成接口排到定义前面，因此精确名称和生成代码需要单独处理。[11 轮对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/lookup.tsv)
- 实际开发目录不应用忽略规则时搜到 83,583 个文件，默认过滤后剩 6,167 个。简单跳过所有 `build` 目录又会漏掉 61 个有用源码文件。现在 Memora 从 Git 跟踪清单扣除命中标准忽略规则的路径，读取工作区真实字节，包含已保存的未提交修改。未跟踪文件和编辑器未保存缓冲区不参与。新增忽略规则后，下一次检索先隐藏旧结果，后台刷新再移除绑定。[范围对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/scope.tsv) · [当前 Git 枚举](../crates/code/src/tree.rs)
- 当前空库回退用 [Rust 并行扫描](../crates/code/src/search/literal.rs)，最多四路，只保留前 K 行。结构索引提交后，才启用 Tree-sitter 提取的符号、BM25、调用与导入关系。源码行命中不冒充符号命中。

## 2. 从云端架构提取单机需要的职责

先讨论了 Pub/Sub、Bigtable、批量与实时队列、GPU workers、专用嵌入模型、同租户复用。单机实现把这些职责放在进程内调度、SQLite 和本机推理进程里。没有部署云端消息或存储服务，也没有训练私有模型。

```mermaid
flowchart TB
  subgraph runtime["memora-runtime · 工作台"]
    open["打开项目、切换项目、轮询文件"] --> git["Git 清单和忽略规则"]
    route{"主服务在建库且 CPU 辅助空闲？"}
    route -->|是| cpu["CPU 编码查询，暂停领取新后台批次"]
    route -->|否| gpu["主服务，支持时使用 Metal"]
    cpu -->|超时或失败| gpu
    mt["可选本地中译英"]
  end
  subgraph code["memora-code · 当前工作树"]
    git --> literal["空库字面行"]
    git --> blob{"仓库、内容、语法与版本命中？"}
    blob -->|否| parse["并行解析与分块"]
    parse --> bind["绑定路径、符号、调用和导入"]
    blob -->|是| bind
    bind --> store["SQLite 全文、位置段、结构关系与向量引用"]
    store --> bulk["摘要批量队列，按文件轮转"]
    bulk --> gpu
    bulk -->|有积压且空闲| helper["CPU 辅助推理"]
    gpu -->|后台批次| commit["核对作用域、输入和版本再提交"]
    helper --> commit --> store
    store --> lexical["名称、BM25、子串和图关系"]
    store --> matrix["常驻矩阵或 SQLite 流式扫描"]
    cpu --> matrix
    gpu -->|查询向量| matrix
    matrix --> first["覆盖率加权、文件校验、首屏"]
    lexical --> first
    first -->|前八条缺失正文| demand["按需正文任务"] --> gpu
    mt --> english["英文词项召回"]
    english --> fuse["本次请求共用可见性检查，按文件 RRF 融合"]
    first --> fuse
  end
  q["原文查询"] --> route
  q --> lexical
  q -->|中文且已配置| mt
  first -->|无译文、过期或未启用| keep["沿用首屏"]
```

图中只有工作台管理双设备。单次 CLI 默认流式读向量，显式开启代码检索的常驻 MCP 与工作台都可以保留矩阵。索引批次由一个 SQLite 所有者提交，未完成的向量槽可恢复任务。推理过程中不跨请求持有数据库写事务。详见 [crate 架构图](../crates/code/README.md)、[工作台入口](../crates/runtime/src/workbench.rs)、[调度器](../crates/runtime/src/indexing.rs) 和 [队列](../crates/code/src/automatic.rs)。

## 3. 二十分钟花在哪里

旧工作台要先算完 58,663 个正文片段和 3,340 个模块。把解析改成最多四线程并调整批次后，首次词项命中从 6.51 s 缩到 3.38 s，但完整建库从 20 分 26.7 秒变成 20 分 35.7 秒。单行编辑实测能保留同一文件 12 个片段中的 11 个向量。**片段复用对编辑有效，对第一次打开帮助有限**，因为 58,663 个正文输入里只有 125 个完全重复。[旧版记录](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/legacy.md)

六秒进程采样中，CLI 主线程 1,060 个样本里有 1,055 个在等待本机模型，模型主线程 946 个样本里有 882 个在等 Metal 同步。另一次自动索引剖析中，队列就绪前的 94.107 s 内有 94.021 s 至少一路请求在途，组批和提交累计分别为 0.534 s 和 1.330 s。线程采样占比不能当作 GPU 利用率，重叠阶段也不能相加。[剖析方法与时间线](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/performance.md)

### 先减少输入，再比较召回

在早期 60 道开发题上，比较不同向量表示。下表命中数依次是文件 Top 1、文件 Top 5、精确符号 Top 12。前两种首段方案按片段输入量计，模块另有 184,917 tokens。

| 检索信号 | 主要输入规模 | 命中数 | 结论 |
| --- | ---: | ---: | --- |
| 词项与结构 | 无向量 | 20 / 26 / 28 | 建库中和离线时可用 |
| 每个文件只取首段 | 313,613 tokens | 13 / 27 / 27 | 很难代表文件后半部 |
| 每个符号取首段 | 5,049,227 tokens | 26 / 38 / 37 | 仍有大量长正文 |
| 符号短摘要加模块 | 853,653 tokens | 26 / 36 / 37 | 冷启动默认策略的依据 |
| 短摘要并打开模块反馈 | 同上 | 21 / 36 / 36 | 模块反馈保持可选 |
| 全正文加模块 | 9,156,766 tokens | 28 / 39 / 38 | 作为完整覆盖对照 |
| 全正文并打开模块反馈 | 同上 | 26 / 39 / 44 | 符号覆盖更好，文件首位下降 |

短摘要保留符号名、文件及部分调用和主题词。所有正文仍进入词项索引，只有向量推迟生成。摘要与模块共 44,015 个引用，按模型输入去重后为 43,662 条。输入 token 减少约 90.7%。**约 97 秒就绪与二十分钟全正文的工作量不同**。同为全正文时，独立流水线为 917.39 s，后续 CLI 全正文对照为 862.25 s。不同入口、批次和版本之间不宜宣称单项算法加速倍数。[表示与吞吐](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/README.md) · [召回原表](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/scores.tsv) · [全正文记录](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/default/full.tsv)

### 批量推理与双设备

只算 40,675 条短摘要，每批上限 32，单槽耗时 303.63 s，统一 KV 的 32 槽耗时 83.18 s。再加模块后，双设备原型 96.83 s，GPU 单独 103.74 s。后续真实工作台的两轮均值分别是 98.39 和 99.49 s，收益约 1.1%。CPU 分担约 17% 的输入，不能据此推算总时间也能节省 17%。[原型](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/auggie/pipeline.tsv) · [产品测量](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/default/timings.tsv)

## 4. 查询慢，到底慢在模型、数据库还是矩阵

第一步是给每段工作计时。开启 `MEMORA_INDEX_PROFILE=1` 后，按进程和单调时钟关联 Git、SQL、模型、向量和返回结果。这样能区分模型请求本身耗时，以及主线程为了等它多花的时间。

| 试验 | 改动 | 前后结果 | 能得出的结论 |
| --- | --- | --- | --- |
| 40 题纯词项 CLI | 先找候选和边端点，再按主键找文件，给限定名建索引 | P50 156.1 → 67.5 ms，P95 187.6 → 91.0 ms | 逐题排名相同。查询计划消除了重复遍历 |
| SQLite 向量读取回放 | 覆盖索引、部分索引、只读有值向量、映射文件页 | 扫描 P50 82.6 → 57.1 → 46.8 ms | 回放只测读取，不能说明召回 |
| 冻结摘要库，MCP 100 题 | 流式改为常驻矩阵 | 端到端 P50 / P95 从 122.30 / 163.80 到 89.40 / 115.30 ms | 100 题返回顺序一致 |
| 同一冻结库，工作台 100 题 | 同上 | 扫描与合并 P50 33.93 → 3.05 ms，端到端 121.15 → 88.10 ms | 不能把扫描倍数套给端到端 |
| 已就绪工作台，四组各 100 题 | 并行获取 Git 可见清单与词项候选，读源码前等清单 | 两组串行 P50 为 81.59、80.65 ms，并行为 63.83、64.21 ms | 四组排序一致，保留实时检查 |

完整证据见 [性能分析](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/performance.md)、[逐题矩阵对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/default/resident-ranks.tsv) 与 [Git 并行对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/default/visibility.tsv)。

### 为什么选择 Accelerate 常驻精确扫描

40,675 × 1,024 个 FP32 数约占 159 MiB。侧实验在同一真实摘要矩阵上直接调用 SGEMV，预热后 41 次调用的 P50 / P95 约为 0.79 / 0.87 ms。12 个邻居探针去掉自身后，前 12 项顺序与双精度参考相同。这是会话中的算子验证，未计 SQLite、候选融合或文件检查。另有可复跑的 [15 题并发微基准](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/accelerate/README.md)，它在批次上限 32 时观察到双设备的矩阵 P50 为 0.87 ms。两次实验的请求路径不同。

实际采用 [常驻矩阵](../crates/code/src/search/matrix.rs)。按作用域和版本核对快照，新正文增量装载。首次多花约 30–34 ms，实测新增 8 行只需约 0.115 ms。当时上限 256 MiB，无法建立一致快照或超限时退回 SQLite。这个规模下没有为节省不到几毫秒的点积引入近似最近邻索引。后续的[容量边界实验](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/matrix.md)测量了越过这一上限时的延迟和内存。

## 5. CPU 与 GPU 如何分工

先导实验只切设备、保留串行执行，单轮 P50 从 92.68 增至 117.60 ms，P95 从 124.85 增至 219.71 ms。CPU 单条查询通常更慢。最终采用的策略同时改变设备选择和执行时序。

1. 空闲且有积压时，主服务和 CPU 辅助进程都领批次。
2. 查询到来时，主服务在忙且 CPU 已验证、空闲，才让 CPU 编码查询。主服务继续建库。查询编码与 Git、词项检索重叠。
3. 查询后 650 ms 内 CPU 不领取新后台批次。CPU 尚未完成上个批次或不可用时，直接使用主服务。辅助请求失败或超过 180 ms 预算则回退。切项目重置状态，单次查询不启动辅助模型。
4. 索引初期按已覆盖的符号比例缩放语义得分，避免少量已编码文件压过全库词项和图证据。文件轮转和查询加权解决的是两个不同问题。

| 早期独立调度对照 | 无查询 | 固定策略 | 自适应与重叠执行 |
| --- | ---: | ---: | ---: |
| 完整就绪均值 | 97.65 s | 117.40 s | 110.19 s |
| 物理向量吞吐 | 447.1/s | 378.1/s | 403.0/s |
| 建库中查询 P50 / P95 | — | 94.22 / 127.60 ms | 87.75 / 118.68 ms |
| 400 次文件 Top 1 / 5、符号 Top 12 | — | 163 / 221 / 227 | 164 / 221 / 228 |

400 次中 364 次交给 CPU。单条向量编码 P50 从 12.26 增至 32.53 ms，主线程到达向量步骤后剩余等待却降至 0.01 ms。带查询建库平均节省 7.21 s，代价是仍比无查询慢 12.54 s。保留自适应为默认，`MEMORA_INDEX_ROUTE=fixed` 用于对照。该轮同时引入重叠执行，不能把全部收益算给 CPU。[分阶段数据](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/scheduling.md) · [实际设备选择](../crates/runtime/src/indexing/router.rs)

## 6. 正文什么时候补，值得为本次查询等待吗

默认将前八条缺失正文排队，不等这一批完成。实验性 `code --refine` 从摘要、词项与图关系的前 48 个候选中保留前八，优先扩到新文件，最多补 16 条，最多轮询 600 ms。就绪后用常数 9 的等权倒数排名融合。参数从开发集筛选。完整正文对照在提问前已建好，冷启动成本不计入下面的查询时间。

| CLI 策略 | 首查 P50 / P95 ms | 首查命中 | 首查新增向量 | 复查 P50 / P95 ms | 复查命中 | 复查新增 |
| --- | ---: | --- | ---: | ---: | --- | ---: |
| 原 60 题，异步 | 156 / 200 | 26 / 39 / 38 | 472 | 130 / 155 | 32 / 39 / 38 | 10 |
| 原 60 题，当次精排 | 481 / 710 | 26 / 40 / 38 | 909 | 153 / 176 | 26 / 40 / 39 | 0 |
| 原 60 题，全正文 | 139 / 169 | 28 / 39 / 38 | 0 | 132 / 155 | 28 / 39 / 38 | 0 |
| 留出 40 题，异步 | 160 / 204 | 24 / 28 / 29 | 316 | 132 / 153 | 24 / 28 / 29 | 10 |
| 留出 40 题，当次精排 | 433 / 544 | 24 / 29 / 29 | 627 | 158 / 181 | 24 / 29 / 29 | 0 |
| 留出 40 题，全正文 | 137 / 160 | 23 / 31 / 31 | 0 | 132 / 161 | 23 / 31 / 31 | 0 |

两组首查各多命中一个 Top 5 文件，精确符号没有增加，首查中位数分别增加约 325 和 273 ms。两种按需策略都保留摘要冷启动。**默认异步补正文，精排留给愿意等待的显式查询。** [对照方法](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/refinement.md) · [参数扫描](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/default/refine-grid.tsv)

## 7. 第一轮四项优化，哪些改善了召回

这轮比较移除四项能力的实验基线与 `b29da05`。四项一起上线时，带查询建库均值 119.78 → 121.94 s，关联工作树 5.37 → 4.68 s。分项判断还需要看专门探针。

| 方案 | 关键实现 | 观察与取舍 |
| --- | --- | --- |
| Git Blob 解析缓存 | 实际工作区字节的 Git Blob ID、独立内容摘要、仓库、语法和提取版本共同判定 | 复用与路径无关的解析结果，路径、导入和调用按工作树重建。重命名、未提交修改和版本失效分别处理 |
| 中文双路 | 原文混合检索与本机翻译并行，英文独立词项检索，每个文件每路只投一次票 | 首屏保持原文首位。缺少翻译模型、无效译文或过期时沿用原结果 |
| 文件覆盖优先与 PageRank | 每轮优先给更多文件一个符号，同层按已解析的文件间调用和导入排序。变更与交互优先 | 第 512 个引用时，目标文件覆盖从 10 增至 21。首屏文件 Top 5 仍为 221/400 |
| 带位置 Trigram | 标识符用 FTS5 相邻位置匹配，正文每六字节采样，至少八字节的子串查六种对齐，再核对原文 | 53 个部分标识符的文件 Top 5 从 14 到 51，69 个正文子串从 5 到 47。正文 P50 从 52.7 增至 62.7 ms |

**中文为何分两路**。侧实验直接拼接译文时文件 Top 5 为 46/100，原文 49/100，双路 59/100。这组是方向验证。工作台将同一路同文件的重复符号折叠，以从 1 开始的文件名次计分，缺席一项贡献为零。

```text
score(file) = 1 / (5 + rank_original) + 0.75 / (5 + rank_english)
```

工作台 400 次查询的文件 Top 5 从首屏 221 到最终 248。中文 200 次从 76 到 103，英文 145 不变。最终 P95 达 245.30 ms，200 次中文里有 11 次未采纳扩展。该轮与其他计算有重叠，后续还做了复测。召回收益主要来自译文提供补充词项，不能归给 PageRank。这个结论也解释了下一轮为什么保留两路而削减重复校验。[四项对照与复测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/combined/README.md) · [位置探针](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/combined/substrings.tsv) · [PageRank](../crates/code/src/automatic/pagerank.rs)

## 8. 第二轮优化，把不变的数据和工作共享起来

同一数据库内，解析缓存、全文文档和向量各自有独立的复用条件。共用缓存不会授予对另一个工作树的检索权限。

| 对象 | 命中条件与失效方式 | 实测 |
| --- | --- | --- |
| [向量](../crates/code/src/automatic/cache.rs) | 同一 Git 仓库、模型权重、表示版本和实际输入。各工作树保留自己的引用，独立克隆不共享 | 新工作树两版均零额外推理。不能把本轮加速归因于再次节省向量计算 |
| [不可变全文文档](../crates/code/src/postings.rs) | 同一解析 Blob 且相对路径相同。文档含路径词项，改名要重建。最后一个引用消失才回收 | 第二棵工作树主库增量 210.97 → 104.60 MiB。定义和标识符各保持 40,675 份，正文文档保持 58,663 份 |
| [分段 Trigram](../crates/code/src/trigram.rs) | 按内容选择边界，每段最多 64 个片段。每条用 24 位词项、6 位片段序号、10 位采样序号 | 位置数据 39.21 → 24.47 MiB。编辑后 117 段复用 84 段，新增位置载荷 918,864 → 219,165 字节，减少 76.1% |
| [双路候选和文件检查](../crates/code/src/search/bilingual.rs) | 每次扩展重新取 Git 清单并复核首屏证据。同一请求内复用校验和重复候选的正文、摘要与邻居 | 中文扩展额外等待 P50 / P95 从 75.20 / 100.33 降到 52.46 / 77.63 ms |
| [调用关系外键](../crates/code/src/lib.rs) | 给 `forwarded` 和 `declared` 建非空部分索引，删除文件时避免两次全扫 | CLI 更新 33 文件，基线 3.895 s，只加两列索引 1.109 s，全部优化 0.986 s。单次隔离对照表明主因是外键查找 |

两个值得保留的反例。第一，复用全文文档后，SQLite 曾因类型亲和性对每个命中扫描符号表，首个大项目请求超时。通过固定连接顺序并让文档键匹配表达式索引恢复按键查找。第二，压缩没有让子串查询更快。两类探针命中持平，标识符 P50 从 48.3 增至 48.8 ms，正文从 58.2 增至 59.5 ms。

修改 33 个文件后，用路径、源码坐标和关系端点对齐，单树与关联树的九类内容均与独立全量重建一致。[存储对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/storage.tsv) · [新增载荷](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/writes.tsv) · [单树一致性](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/parity.tsv) · [关联树一致性](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/linked_parity.tsv)

## 9. 最终配对结果与退化

最后一轮比较的两版均启用中文双路。最后一列为优化前后的命中数，顺序仍为文件 Top 1、去重文件 Top 5、精确符号 Top 12。所有耗时均为工作台 HTTP 端到端毫秒，包含等待可选译文和解析响应，不含页面绘制。

| 场景 | 次数 | P50 | P95 | 命中数 |
| --- | ---: | ---: | ---: | --- |
| 建库中，首屏 | 400 | 82.59 → 86.61 | 122.27 → 129.05 | 159 / 224 / 219 → 160 / 224 / 220 |
| 建库中，最终 | 400 | 126.56 → 112.69 | 207.27 → 189.01 | 159 / 253 / 232 → 160 / 253 / 233 |
| 中文最终 | 200 | 158.15 → 137.04 | 231.91 → 201.78 | 48 / 108 / 88 → 48 / 108 / 88 |
| 英文单路 | 200 | 83.02 → 89.08 | 112.57 → 117.21 | 111 / 145 / 144 → 112 / 145 / 145 |
| 原 60 题最终 | 240 | 119.18 → 110.15 | 205.70 → 188.18 | 80 / 141 / 128 → 80 / 141 / 129 |
| 留出 40 题最终 | 160 | 130.91 → 114.62 | 207.27 → 189.01 | 79 / 112 / 104 → 80 / 112 / 104 |
| 主树就绪，最终 | 100 | 132.94 → 115.22 | 199.90 → 190.90 | 51 / 69 / 66 → 51 / 69 / 66 |
| 关联树恢复后，最终 | 100 | 136.75 → 137.78 | 215.16 → 241.32 | 51 / 69 / 66 → 52 / 69 / 66 |

按首批、25%、50%、80% 四个触发点拆开，最终文件 Top 5 两版分别都是 59、61、64、69 次。每阶段各 100 次。优化版 P95 分别为 163.72、188.18、184.38、196.83 ms，四段均下降。实际中位覆盖率约为 2%、27%、52%、82%。**建库时最终延迟改善，文件 Top 5 没有净变化。** 不能把同一版内中文扩展新增的命中，再记作两版之间的收益。

三个退化值得追踪。

1. 首屏 P95 增加 5.5%，英文 P50 增加 7.3%。服务端定义检索中位数从 8.75 增至 10.48 ms，片段检索从 22.46 增至 24.83 ms，矩阵点积仍为 0.71 ms。
2. 关联工作树打开更快，但就绪后查询 P95 增加 12.2%。打开项目和项目内查询必须分别验收。
3. 完整就绪时，原 60 题最终文件 Top 5 从 40 到 41，留出 40 题从 29 到 28。留出第 29 题的两版首屏均未命中，基线译文补到第 4，优化版往返 343.63 ms 未采纳扩展。300 ms 是采纳预算，不能保证客户端总耗时小于 300 ms。

[分阶段及分语言成绩](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/scores.tsv) · [基线逐题](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/before.tsv) · [优化版逐题](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/queries.tsv) · [分项计时](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/spans.tsv)

## 10. 相关尝试，图关系与可选重排

这一节给出同仓库的相关工作，帮助区分“目标进不来”和“目标已进来但排错了”。下面的题库、提交或入口不同，没有计入上一节的 400 次请求。

- **结构关系。** [Graph P0](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/graph/README.md) 在 Memora 自身的 32 道新题上，旧图到新图的符号首位从 17 到 19，前八仍为 29。[Graph P1](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/p1/README.md) 在 16 条诊断路径上，将 Rust 接收者推断与 HTTP 分发关联结合，找齐整条路径的次数从 2 到 11。它支持跨层导航，不能推断任意代码库的首位命中率都会增加。
- **本地 R2 和 GAR。** [较早的 Pero 同轮评测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/README.md)中，100 题初排、R2、R2 加一轮图扩展的符号首位分别为 38、34、34，P50 为 173、318、396 ms。GAR 有 3 个目标被挤出前 12。两者保留为可选项。
- **本地双路与按需 Jev。** [新版调用图上的独立 CLI 对照](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/routing.md)中，100 题初排、本地双路、按需 Jev 的符号首位分别为 32、32、40，文件 Top 5 为 66、69、69，P50 为 189、280、1,074 ms。按需 Jev 跳过 15 题，69 题发一批、16 题发两批，共 101 次请求。扩大窗口抵消了跳过请求带来的次数节省。早期版本的符号首位 38 与这里的 32 不能混作同一基线。
- **使用边界。** 默认构建不启用 Jev。构建时选择 `--features jev` 后，CLI 的 `--rerank=bilingual` 仅作本地融合，`--rerank=jev` 可向 TypeSafe 发送问题、译文、文件路径和代码片段并产生费用。它不参与工作台默认路径。此次整合只做离线检查，没有补发 Jev 或 Auggie 请求。

## 11. 最终整合与如何复验

`f400f31` 合入工作台运行时重构、[独立 Accelerate 实验](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/accelerate/README.md)和可选 Jev 分支。双路检索由 `memora-runtime` 调用 `memora-code`，HTTP 适配仍在 `src/web.rs`。以下是默认 release 在同一 Pero 快照上跑的**单轮集成验证**，使用轮换 0，没有配对重跑另一个版本。

| 场景 | 结果 |
| --- | --- |
| 空库带查询建库 | 111.95 s，主服务 38,080 条、CPU 6,280 条，含 698 个正文引用 |
| 建库中 100 次 | 首屏 P50 / P95 为 88.31 / 122.46 ms，最终 112.19 / 172.03 ms。命中 39 / 53 / 51 → 39 / 63 / 55 |
| 路由和翻译 | 91 次主查询走 CPU，9 次走主服务，无设备回退。50 次中文扩展全部成功 |
| 就绪后复查 | 本轮仅 25 道中文题，最终命中 11 / 19 / 18，不能与完整 100 题直接比较 |
| 关联工作树 | 3.63 s 就绪，3,307 次 Blob 命中，零新增推理。修改 33 文件 2.77 s，恢复 2.64 s |

[整合版建库](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/integrated/runs.tsv) · [工作树生命周期](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/integrated/lifecycle.tsv) · [逐题结果](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/integrated/queries.tsv) · [统计](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/integrated/scores.tsv)

### 复现条件

- 机器为 Apple M4 Max，16 核 CPU、40 核 GPU、64 GB 统一内存。推理使用 llama-server b12973、Qwen3-Embedding-0.6B Q8_0、1024 维。本地翻译为 OPUS-MT zh-en、CTranslate2 4.9.4、CPU 三线程、beam 1。使用已下载的模型，清空应用库，不清系统文件缓存。
- Pero 共 6,171 个 Git 文件，3,307 个受支持源码文件、40,675 个符号、3,340 个模块和 58,663 个正文片段。后期新增 29 个仅用于依赖证据的清单行，因此状态为 3,336 个文件。没有增加 29 份解析或向量任务。
- [题集说明](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/README.md)中的 60 道开发题和 40 道留出题各有一半中文、一半英文。按路径去重后计算文件排名，精确符号需文件、末级名称和定义起始行相同。每题仅一个标注目标，命中率不代表所有合理答案的召回。留出集经历多次观察，后续调参应换新题。
- 四轮按题号轮换，在首批和 25%、50%、80% 时各发 25 题，目标间隔 260 ms。400 次请求来自同一百题，每题出现四次。就绪后每轮再查 25 题，最后一轮还在恢复后的关联树跑全套。P50 取中位数，P95 取升序第 ⌈0.95n⌉ 项。冷启动探针每版五次、工作树生命周期每版四次，这两组的 P95 实际都是样本最大值。
- [历史对照说明](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/shared/README.md)列出两个产品版本。按其要求设置 `BEFORE`、`AFTER`、`PERO`、`SERVER`、`MODEL`、`MEMORA_MT_PYTHON`、`MEMORA_MT_ZH_EN`、`RAW` 和 `OUT`，运行下列第一条命令。第二组命令用于单独验证当前默认构建。保持端口 18885 空闲，原始日志和临时库留在本机。

请在[评测工作树](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/README.md#running-the-imported-suites)中执行。

```sh
bash eval/indexing/shared/reproduce.sh

cargo build --release --locked
MEMORA_INDEX_PROFILE=1 python3 eval/indexing/schedule.py \
  --binary target/release/memora --source "$PERO" --server "$SERVER" --model "$MODEL" \
  --policy adaptive --rotation 0 --worktrees --bilingual \
  > "$RAW/integrated.jsonl" 2> "$RAW/integrated.trace"
```

### 下轮实验优先级

1. **先解决首屏和多工作树退化。** 对单工作树直接定位与多工作树按项目过滤分别做查询计划和端到端对照。按 1、2、4 棵树测，比较每题有序结果、忽略规则变更和 P95，避免只看打开速度。
2. **把中文扩展预算用在能补充结果的请求上。** 分开测翻译、英文 BM25、文件复核与融合，在新留出题上比较固定预算和按剩余时间早退。单列超时导致的丢失与首屏被保留的错误。
3. **要缩短完整就绪时间，继续测每个输入的 token 成本和模型吞吐。** 固定召回、正文策略和设备配置再换表示或模型。仅优化矩阵点积很难改变接近百秒的首次建库。SCIP、专用模型训练和分布式任务服务没有在这轮落地。后续把“可搜索”和“摘要全部写完”拆开的设计见[渐进就绪](progressive-indexing.md)。上文的秒数和命中数都是更早实验的记录，不是该设计的实测。
