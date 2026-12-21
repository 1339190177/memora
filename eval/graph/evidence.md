# 统一证据图验收记录

本次测试在 macOS arm64 本机运行。主体是 Memora 的 Rust 工作树实现。对照使用 [Graphify v8 的固定源码](https://github.com/Graphify-Labs/graphify/tree/2229fd5871a460d383406b889fe3ba1f7108a418)，调用原始 `extract`、`validate` 和 `serve` 函数。测试不调用远程模型，不改动作为输入的工作树。[使用方式与实现计划](../../docs/evidence-graph.md)

## 全仓建图与证据回查

[验收脚本](evidence.py) 在临时目录中从本地 Git 仓库读取两个固定提交。首次执行 `graph build --output` 包含建库、索引、解析、重连和原生 JSON 导出。第二次对同一工作树和数据库重新运行。校验两份文件字节一致，节点 ID 唯一，所有边和流程组成员都能指向实际节点。查询、路径和社区计时各包含一次完整 CLI 进程启动及工作树刷新，使用已建好的索引。

| 指标 | Memora | Pero |
|---|---:|---:|
| 提交 | `3c5221296ffab36344d8d9b7025cad91611cd027` | `bab5d83356144475b18861f72b718d992dbc7770` |
| 代码符号 | 12,345 | 84,326 |
| Markdown 文档 | 121 | 753 |
| 全部节点 | 14,826 | 101,999 |
| 有向边，含不同证据位置 | 68,137 | 529,758 |
| 文档到代码符号的引用 | 200 | 1,009 |
| 歧义引用 / 未解析引用 | 298 / 1,298 | 1,651 / 4,660 |
| 敏感标记跳过计数 | 0 | 2 |
| Leiden 社区 | 85 | 381 |
| 首次建图与导出 | 2.841 s | 39.791 s |
| 复用索引后导出 | 0.170 s | 1.124 s |
| 两跳路径 | 0.144 s | 0.788 s |
| 显式起点两跳子图 | 0.129 s | 0.795 s |
| 社区分析 | 0.260 s | 1.859 s |

这些是单次本机观测值，未测服务并发吞吐或生产延迟分位数。引用计数包含平行证据。歧义和未解析包括代码示例、缺少定义以及外部名称，不能用它们直接推算准确率或召回率。

- **Memora** 从 `README.md:343` 的 `MemoraService::open` 进入 `crates/runtime/src/lib.rs`，在第 117 行调用 `MemoryStore::connection`。路径最低置信度 0.68，整条路径含推断。4 个进程共享同一份 SQLite，连续 12 次路径查询均返回相同结果。
- **Pero** 从 `agent/harness/go/session/README.md:11` 的 `JSONLSessionPersistence.Attach` 到 `persistence.go:212` 的 `cloneEvents` 调用，目标定义在 `fork.go:176`。最低分 0.90，Go 解析器标记了 `ambiguous`，分数不消除该歧义。
- 两条路径逐跳核对文件、行号和原文标识符，验证反查方向、调用链及子图是否含最终目标。Graphify 原版还读取了 Memora 全仓的兼容导出，节点、边、社区总数与指定路径的两处证据一致。Pero 全仓核对了原生导出。

## 对照 Graphify

### 同一输入上的确定性引用

[29 处核对清单](evidence-citations.tsv) 先记录文档行、具体引用、预期目标文件和定义行，再用[比较脚本](evidence_citations.py)运行两套提取器，记录[逐处结果](evidence-citation-results.tsv)。将每条 `REFERENCES` 的文档文件、引用行、目标文件、定义行四个字段与清单匹配。只连到文件、连到同名错误定义或缺少位置不计命中。上游对切片以外文件的引用也不算命中。

| 代码与 Markdown 切片 | 文件 | 样本 | Memora | Graphify v8 |
|---|---:|---:|---:|---:|
| Memora 的 Rust 和 Markdown，排除 vendor | 523 | 19 | 18 | 0 |
| Pero 的 agent/harness/go 目录，Go 和 Markdown | 974 | 10 | 7 | 4 |

这是一组有意选择的正例，包含前述两条路径，并非随机抽样或独立盲测。没有标注每个返回关系的真假，不评价全图精度、跨语言总体优劣或模型抽取准确率。Rust 样本中原版提取器确实返回文档到文件的链接，例如 `docs/architecture.md:144` 到 `crates/runtime/src/host.rs`，但未产生本表要求的目标定义行关系。未运行上游的语义增强。Memora 未命中的 `Workbench`、`Session`、`Resolve`、`Override` 都有多个候选，没有任选一个定义。

### 独立的互操作检查

在合成的四文件 Markdown + Python 工程中，两套提取器都找到了三处代码引用和一处函数调用，并对齐引用行和定义行。将 Memora 的 `--format graphify` 输出交给 Graphify 的 `validate.assert_valid` 与 `serve._read_graph`，验证有向多重边和流程组。再调用原始 BFS、DFS 和路径函数，退款政策到持久化函数为三跳，反向有向无解，反向无向三跳。

[搜索单测](../../crates/runtime/src/graph/evidence/tests.rs) 还对 24 张六节点测试图的每对起终点、三个深度和两种成本共 5184 个组合，与有界穷举结果交叉核对。加入 0.3 的弱直连后，按跳数得到一跳，加权选出三跳、最低置信度 0.75 的路径。另有 DFS 重访、环、平行边、预算、孤立点和枢纽裁剪用例。
