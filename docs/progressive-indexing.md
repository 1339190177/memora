# 渐进就绪与延迟预算

打开大仓库时，词项检索和每个文件的首个符号向量可以先用。其余符号摘要继续在后台写完。按需正文从来不属于这条队列，也不推动下面任何一个阶段。

工作台状态仍使用原来的 `phase`。`ready` 表示交互搜索可以开始。它不再隐含“队列里的摘要已经全部嵌入”。下面的字段把这两件事分开。

| 字段 | 含义 |
| --- | --- |
| `readiness` | 当前覆盖阶段 |
| `search_ready` | 交互搜索是否已经打开。前台查询把 `phase` 暂时打成 `yielding` 时，这个字段保持不变 |
| `background` | `search_ready` 已经为真，摘要尾部仍在写 |
| `schedule` | 吞吐、剩余时间、队列深度、暂停和前台等待 |

`phase=ready` 且 `background=false` 才是摘要索引写完。Web 进度条和桌面端轮询在 `background=true` 时继续更新。

## 阶段

阶段看还没提交的摘要，包括已经派出、仍在途的批次。`retry` 把在途工作算回队列，阶段不会先跳上去再退回来。`demand` 正文不参与任何阶段。

| `readiness` | 条件 |
| --- | --- |
| `pending` | 全文和结构索引还没建好 |
| `lexical_ready` | 可以做 BM25 和结构检索，还没有向量 |
| `hybrid_partial` | 已经有一部分向量，文件覆盖还没完成 |
| `file_coverage_ready` | 变更文件、最近 8 个文件，以及每个其余文件的首个符号都已提交 |
| `module_coverage_ready` | 模块摘要也已提交 |
| `summary_index_complete` | 符号和模块摘要都已提交 |

变更文件里的全部符号、以及最近 8 个文件里的全部符号，都算在文件覆盖里。冷启动没有“变更文件”，所以文件覆盖就是每个有符号的文件先嵌入一个符号。

## 什么时候提前打开搜索

用已经测到的有效 token 吞吐估计尾部还要多久：

```text
tail_seconds ≈ 剩余 token / 有效 tokens/s
```

有效吞吐是仍在运行的推理通道上 `token / 批次耗时` 之和。CPU 辅助进程停掉后不再把它以前的样本算进剩余时间。还没有任何批次返回时不估计，搜索保持关闭，避免把冷启动先验当成测量值。

默认策略：

| 估计 | 行为 |
| --- | --- |
| 尾部不超过 300 秒，或还没有样本 | 写完所有摘要再把 `phase` 设为 `ready` |
| 尾部超过 300 秒，且已经到达目标阶段 | `search_ready=true`，`background=true`，摘要继续写。同一轮队列里一旦打开就保持打开，尾部缩短或吞吐抖动不会把 `phase` 退回 `embedding` |

默认目标阶段是 `file_coverage_ready`。GPU、热重启、少量增量编辑和单次查询因此仍走完整构建：它们的尾部通常落在 300 秒以内，或者队列本来就是空的。慢设备上的大仓库会在文件覆盖后打开搜索。这个判断看的是测到的剩余时间，不是“有没有 GPU”这个开关。

第一批的大小仍要用一个先验，否则无法组出第一批。CPU 形态用 40 ms 固定开销和 800 token/s，加速器形态用 25 ms 和 6,000 token/s。模块摘要在被测到之前按每条 47 token 估计，符号摘要按 14 token。这些数只用于第一批和尚未观测的种类，第一批返回后就被替换。它们不是本次变更测到的吞吐，也不是召回结果。

## 批次延迟

[分平台实测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/interactive.md)建议优先看完整检索 P95 和普通、模块两类吞吐。4 核 4 GiB Docker CPU 混合负载可设置 `MEMORA_INDEX_BATCH=time` 保护前台查询。M4 Max 的 Metal 主端点配合 CPU 辅助端点时，保留默认 `scheduled`。这些是部署建议，程序不会自动按平台切换。配置变化后重新启动工作台。

下一批的 token 上限是：

```text
T_batch ≈ T_overhead + N_tokens / R_infer
N_tokens = max(T_budget - T_overhead, 一条文本) × R_infer
```

`T_budget` 默认 250 ms。开销取该通道上见过的较短请求，推理速率来自 `token / (耗时 - 开销)`。预算比开销还短时仍派出一条，避免长摘要把队列卡住。条数上限在主服务支持统一 KV 时是 32，否则是 8。组批与发送共用 8,192 token 的保守保护上限，要求 UTF-8 字节总数加上每条输入预留的两个边界 token 不超过 8,192。CPU 辅助通道使用自己的速率，不沿用主服务的批次。

前台查询会在 `take` 之前暂停新的后台批次。已经发出的那一批会跑完，所以批次必须先被预算限制住，而不是等它变成数秒后再让出。每条通道同时只有一批在途。CPU 辅助通道在查询后的 650 ms 内也不会领新的后台批次，主服务可以继续。

文件覆盖提交完成之前不跑 PageRank。其后只重排剩余符号，模块摘要保持原来的扫描顺序。默认优先查询命中的文件，再按 PageRank 处理普通文件，最后处理路径中含 `generated`、`__generated__`、`dist` 或 `bundles` 的文件。

设置 `MEMORA_INDEX_TAIL=graph` 可试用跨文件轮转。文件内先看公共接口和已解析的独立调用者数量。最近一次 Git 提交涉及的文件最多提前两轮，查询命中的文件最多提前四轮。新查询只重排尚未领取的任务。设置 `file` 或移除变量后，下一次创建的队列恢复默认顺序。详见 [Pero 相同时间与 token 预算的双留出集回放](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/priority/README.md)。

设置 `MEMORA_INDEX_TAIL=hybrid` 可试用[分阶段混合调度](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/hybrid/README.md)。第一次排序时记录未领取的去重符号摘要数量。前一半沿用 Graph，接下来四分之一按文件、文件、文件、Graph 轮转，最后四分之一按默认文件顺序取剩余项。两个顺序都跳过已选输入。新的查询提示可以改变未领取项的先后，阶段进度仍以本轮队列的初始数量为准。重建队列时按剩余工作量重新分段。阶段切换不依赖设备速度或 token 估算。

### 部分索引的候选融合

`MEMORA_PARTIAL_FUSION=stable` 可独立试用[语义名次校准和短名单保护](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/stability/README.md)，可搭配任意尾部索引顺序。仅在自动索引仍有部分符号缺少向量时，对普通描述和实现类问题启用。精确名称、显式文件、外部提示、测试或调用关系查询保持原有策略。全部符号就绪后自动使用原来的分数和排序。

设置 `MEMORA_PARTIAL_FUSION=balanced` 可在相同条件下进一步启用[逐符号词法保护](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/lexical/README.md)。当定义、片段和词组都命中且词组在第一页，查询会一次性检查缺少相似度的这些符号是否已有摘要向量。对尚无向量的符号，词组名次暂时承担词组通道中局部语义重排的 45% 权重。符号向量可用后恢复语义打分，低相似度不会触发补偿。文件、模块和正文向量不参与此判断。

设置 `MEMORA_PARTIAL_FUSION=continuous` 可试用[跨阶段短名单保护](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/continuity/README.md)。它沿用 `balanced` 的查询限制，全部摘要就绪后仍保护短名单和关联片段。全量时不再查询缺失绑定，原始融合分与全量默认策略相同，最终返回顺序可能不同。

设符号向量覆盖率为 c，候选语义名次为 r。原策略把语义票乘以 c，试验策略先把 r 估为 r/c 再计算倒数排名分。前者会把已经排名靠前的候选与末尾候选一起压低。后者假定已覆盖符号近似均匀抽样。实际调度有优先级，估计可能偏高。

短名单保护仅用于至少六条的结果页。语义前两名可在重排后补回后半页的较弱位置。纯词法命中、受保护的融合前半页候选和语义前一页均不能被这一步替换。在 `balanced` 和 `continuous` 下，词组和融合排名均在第一页、三路词法证据齐全的普通源码候选也受保护。语义前两名补位后，最多再为其中一个尚无向量的候选补位，沿用相同的替换限制。正常的可见性、内容摘要校验和返回数量限制始终生效。所有操作复用本次查询的分数，无需新增嵌入请求。

在上述补位之后，`continuous` 最多再补一个候选。它先检查第二页里定义、片段和词组均命中、词组名次在第一页的非测试实现。若后半页有同文件、同样满足三路条件的测试，可交换两者。这个特例允许替换语义前列的测试，但不用于测试意图。若实现仍缺少向量，且其文件已进入前半页，还可替换一个未受保护且语义排名在第一页之外的后半页结果。

若未补位，再从重排后的前八页筛选语义排名在前四页、有词法片段命中的非测试源码，考虑其中语义排名最高的两项。掉出第一页的候选只能替换后半页未受保护、语义名次更低且不在语义第一页的结果。每次搜索独立计算，不保存上次查询的返回列表。

设置 `MEMORA_PARTIAL_FUSION=files` 可在 `continuous` 基础上试用[文件证据聚合](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/files/README.md)。在片段选择和可见性校验之后，按路径汇总返回页中每个文件的标识符和限定名证据。文件按原顺序从 1 编号，用（1 + 独立证据数）除以文件名次，分数相同沿用原序。只前移文件首次出现的结果，保留页内所有符号。此步骤不补回整页都缺失的文件。

该步骤用于开启扩展的自动语义检索中的描述性查询，包括调用者问题。测试、影响分析、精确符号、文件限定、显式提示以及已有优先实现的查询保持原序。文件和符号两种排位分别统计，任何位置的文件都可能因为其他文件的独立证据更多而后移。完整索引也采用同一规则。

## 状态里能看到什么

`schedule` 对象：

| 字段 | 含义 |
| --- | --- |
| `mode` | `fast_full` 或 `progressive` |
| `target` | 配置的提前打开阶段 |
| `items_per_sec`, `tokens_per_sec` | 已测到的有效吞吐。没有样本时是 0 |
| `eta_seconds` | 剩余摘要的估计秒数。没有样本时省略 |
| `tail_eta_seconds` | 目标阶段之后的尾部秒数 |
| `wall_eta` | 是否按实际提交时间校准 ETA。吞吐字段仍按模型请求计量 |
| `work` | 按 `brief`、`module`、`body` 统计唯一输入、剩余输入、已复用行、新覆盖行、重试与丢弃 |
| `dispatch_paused` | 前台查询正在阻止新批次 |
| `cpu_reserved` | CPU 辅助通道因最近的查询而不领后台批次 |
| `overhead_ms`, `batch_budget_ms`, `batch_tokens` | 当前开销、预算和主服务的 token 上限 |
| `queue` | `changed`、`recent`、`overview`、`modules`、`brief`、`demand` |
| `foreground_active`, `foreground_waits`, `foreground_wait_ms` | 索引线程因前台让出的次数和累计时间 |
| `queries`, `query_wait_ms` | 查询编码次数和编码耗时 |
| `reserve_denials` | CPU 辅助通道因查询保留而拒绝领批次的次数 |

`MEMORA_INDEX_PROFILE=1` 仍记录 `model.search_ready` 和原来的 `model.ready`。前者是交互搜索打开，后者是摘要队列排空。

## 配置与回退

| 变量 | 默认 | 作用 |
| --- | --- | --- |
| `MEMORA_INDEX_READY_STAGE` | `file_coverage` | 长尾时提前打开搜索的阶段 |
| `MEMORA_INDEX_FAST_COMPLETE_SECS` | `300` | 尾部不超过这个秒数就写完再打开 |
| `MEMORA_INDEX_ETA` | `legacy` | `wall` 试用[按提交时间校准的估计](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/eta/README.md)，恢复 `legacy` 即回退。批次策略与门槛独立配置 |
| `MEMORA_INDEX_BATCH_BUDGET_MS` | `250` | 默认调度器单批目标延迟，允许 20 到 5000 |
| `MEMORA_INDEX_BATCH` | `scheduled` | 可切到实验性 `time` 或历史 `legacy` 组批策略 |
| `MEMORA_INDEX_TAIL` | `file` | `graph` 试用符号轮转，`hybrid` 试用分阶段混合调度 |
| `MEMORA_PARTIAL_FUSION` | `legacy` | `stable` 试用部分索引的语义名次校准和短名单保护，`balanced` 增加逐符号词法保护，`continuous` 还保护有片段支持的语义候选并延续至全量，`files` 进一步按文件聚合返回页证据 |
| `MEMORA_INDEX_MATRIX_MIB` | 自动 | 限制每个常驻读取端的 FP32 向量容量，单位 MiB，只能下调 |
| `MEMORA_INDEX_MATRIX` | 开启 | 设为 `0` 可强制使用流式扫描 |

阶段还接受 `module_coverage`、`summary_complete`、`lexical`、`hybrid_partial`，以及同名的 `*_ready` 形式。无法解析的值会落回默认。

恢复“`phase=ready` 表示摘要全部写完”：

```sh
MEMORA_INDEX_READY_STAGE=summary_complete
```

或者把 `MEMORA_INDEX_FAST_COMPLETE_SECS` 设得高于任何实际构建，例如 `100000`。把后者设为 `0` 会在到达目标阶段后，只要尾部仍大于 0 秒就打开搜索。`MEMORA_INDEX_ROUTE=fixed` 仍然只关闭查询期间的 CPU 辅助路由，不改变就绪阶段。

## 验证范围

原始就绪状态测试未测量推理吞吐。后续独立实验覆盖了 [Pero 双留出集消融](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/partial/README.md)和[常驻读取端的 macOS 与 Docker CPU 回归](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/matrix.md)。冻结快照上的消融不包含后台竞争。Linux 上主服务是否把层放到 GPU，是另一件事：`Embedding::configure` 不传 `-ngl`，带 `-ngl 0` 的 CPU 辅助进程只在 macOS aarch64 且至少 8 核时启用。本变更不改这些标志。

消融计划见 [eval/indexing/progressive.md](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/progressive.md)。
