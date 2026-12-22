# 统一证据图验收记录

本次测试在 macOS arm64 本机运行。主体是 Memora 的 Rust 工作树实现。对照使用 [Graphify v8 的固定源码](https://github.com/Graphify-Labs/graphify/tree/2229fd5871a460d383406b889fe3ba1f7108a418)，调用原始 `extract`、`validate` 和 `serve` 函数。测试不调用远程模型，不改动作为输入的工作树。[使用方式与实现计划](../../docs/evidence-graph.md)

## 全仓建图与证据回查

[验收脚本](evidence.py) 在临时目录中从本地 Git 仓库读取两个固定提交。[本次结果与文件摘要](evidence-build-results.tsv)来自整合主线后的可执行文件。首次执行 `graph build --output` 包含建库、索引、解析、重连和原生 JSON 导出。第二次对同一工作树和数据库重新运行。校验两份文件字节一致，节点 ID 唯一，所有边和流程组成员都能指向实际节点。查询、路径和社区计时各包含一次完整 CLI 进程启动及工作树刷新，使用已建好的索引。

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
| 首次建图与导出 | 2.972 s | 18.848 s |
| 复用索引后导出 | 0.188 s | 1.114 s |
| 两跳路径 | 0.143 s | 0.842 s |
| 显式起点两跳子图 | 0.131 s | 0.812 s |
| 社区分析 | 0.267 s | 1.968 s |

以上时间取自默认和最小特性测试结束后的一次本机运行。并行编译或执行其他测试时，同一版本在 Pero 上首次建图与导出曾耗时 32.264 s。未测服务并发吞吐或生产延迟分位数。引用计数包含平行证据。歧义和未解析包括代码示例、缺少定义以及外部名称，不能用它们直接推算准确率或召回率。

- **Memora** 从 `README.md:343` 的 `MemoraService::open` 进入 `crates/runtime/src/lib.rs`，在第 117 行调用 `MemoryStore::connection`。路径最低置信度 0.68，整条路径含推断。4 个进程共享同一份 SQLite，连续 12 次路径查询均返回相同结果。
- **Pero** 从 `agent/harness/go/session/README.md:11` 的 `JSONLSessionPersistence.Attach` 到 `persistence.go:212` 的 `cloneEvents` 调用，目标定义在 `fork.go:176`。最低分 0.90，Go 解析器标记了 `ambiguous`，分数不消除该歧义。
- 两条路径逐跳核对文件、行号和原文标识符，验证反查方向、调用链及子图是否含最终目标。Graphify 原版成功校验并加载两个全仓的兼容导出，保留有向多重边。核对节点、边、社区、流程组总数，以及两条路径每一跳的文件、行号、关系类型、置信度和来源。

原生快照和 Graphify 快照各导出两次，分别逐字节核对。此外，在不同路径和另一套已用过的 SQLite 索引上重放同一提交，两仓库、两种格式的四份 SHA-256 均与新库一致。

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

## 从自然语言问题选择起点

[48 个问题与预期目标](evidence-seeds.tsv)分成三轮，每轮各有 8 个 Memora 和 8 个 Pero 问题。每个问题只标一个章节或符号。两次锁定时清单的 SHA-256 分别为 `99735bc2bfcb2e0b9347ca65e0c6e5027dc44d1835513a16cc74b61faa0cdd94`（32 题）与 `38caaad5a8bfcb6c89fa7ebf55bc74017814ef4b48b9c622f0911443e906b16f`（48 题）。问题由实现者阅读源码与文档后撰写，不是独立用户流量。

[对照脚本](evidence_seeds.py)在同一 checkout 上分别建库，先校验目标确实存在，然后交替执行两个版本。每次只传问题原文与 `--limit 3`。只按 `seeds` 中的精确目标记录排名，未命中记 0。查询返回的邻居、同义答案、相邻章节和目标章节的子步骤都不计入。时间包含启动 CLI、刷新索引、建图和输出 JSON。

[第一次对照](evidence-seeds-observed.tsv)使用 `48e14c5` 和 `3a66b69`。引入词项覆盖率和标签长度后，开发集首位从 9 增至 14，前三从 14 增至 16。`code.read` 和 Windows ACL 两题从第一降至第二。随后新增的 `fresh` 集首位从 3 增至 4，前三从 5 增至 10。分析这轮结果时发现，排在目标前面的长章节容易命中更多通用词，因此这两轮都已参与优化。

[第二次对照](evidence-seed-results.tsv)以 `3a66b69` 为基线，测试 `0c1e889` 的正文长度校正和路径词项复用。标题与路径仍单独加权。`heldout` 是该改动完成后才加入的 16 道新题，冻结后没有再按结果调整排序。

| 题组 | 首位 | 前三 | 排名上升 / 下降 / 不变 |
|---|---:|---:|---:|
| dev，16 题 | 14 → 16 | 16 → 16 | 2 / 0 / 14 |
| fresh，16 题 | 4 → 12 | 10 → 13 | 9 / 0 / 7 |
| heldout，16 题 | 7 → 8 | 11 → 11 | 1 / 2 / 13 |

最后一轮中，首轮工具目录的字节数从第三升至第一。连接器游标失效与 Notebook Inspector 权限两题均从第二降至第三。五题都未进入前三，例如 Notebook CI 问题的首个起点是正确章节里的第 81 行步骤。前三覆盖没有提升，不能据此宣称一般问题召回明显改善。已知章节、文件或符号时可用 `--seed` 精确指定，直接跳过这层排序。

仅看最后一轮，Memora 每题中位耗时为 189.2 → 190.9 ms，Pero 为 1186.6 → 1088.5 ms。每题每版只测一次，这些差值不足以作稳定的性能结论。

### 起点之外，沿图还能找回什么

合入主线 `8aa6378` 后，使用 `43cd717` 的可执行文件再跑同一组问题，这次只传问题原文，使用默认双向三跳和 CLI 的 32 节点、32768 字节上限。[逐题子图结果](evidence-expanded.tsv)保留起点、目标深度、节点和边数、裁剪标记。深度 0 表示起点，1 到 3 表示通过边扩展进入结果，-1 表示未返回。每个非起点都检查是否有来自上一层的证据边，所有起点和顺序与上次逐题一致。

| 题组 | 起点已命中 | 经扩展新增 | 目标在返回子图中 | 结果被裁剪 |
|---|---:|---:|---:|---:|
| dev | 16 | 0 | 16 | 13 |
| fresh | 13 | 1 | 14 | 13 |
| heldout | 11 | 3 | 14 | 14 |

在最后一轮中，Notebook CI 从步骤沿一跳找回父章节。DirectContext 和会话中的 MCP 示例分别沿两跳找回目标。多来源 token 预算和快捷键前缀冲突两题没有找到指定章节。三组返回节点数的中位数都是 32。扩展使用了更多输出空间，这项观测衡量返回内容是否覆盖标注位置，不能说明模型读到了它、生成了正确答案，或优于相同预算的其他检索器。

### 审查后回归

修复长章节正文、行号和深度优先遍历的重复边后，用同一份锁定的题目和原有排序参数[复跑 48 题](evidence-expanded-review.tsv)。每题的目标排名和返回深度都与上表一致。两个 Pero 问题的其他起点有变化。定时任务漏触发问题交换了第二、第三起点。Worker 配对码重试问题仍以决策章节为第一起点，`crates/pero-worker/README.md#remote-worker` 不再入选。该题返回节点由 32 个减到 6 个，留出集触发裁剪的题数由 14 降为 13。这是对已知问题的回归检查，不作为新的盲测。

两个固定项目的原生和 Graphify 快照摘要均未变化。29 条文档到代码的引用对照结果逐字节一致。[集成测试](../../crates/runtime/tests/evidence_graph.rs)另覆盖重名消失后直接复用模型结果、成功刷新为空、失败与未处理批次保留、审核决定保留、长行分批续跑与跨行证据定位。[浏览器回归](../../scripts/check_workbench.cjs)用真实 CLI 导出离线页面，核对关系筛选、窄屏布局、无路径提示和源码预览。

## 本机模型、MCP 和回归边界

- **模型提取**　通过回环服务调用本机 `llama3.1:8b`，只提交三行合成关系和该节标题。一次请求产生 3 条待审候选。第 4 行的 `RefundService implements Refund Policy` 绑定到 Python 类和另一份文档中的标题。默认查询不可见，显式查看候选可见，批准后最低分 0.75，撤销后即使查看候选也不可见。重复建图复用 1 批，请求数为 0。真实仓库均未发给模型，未测开放域语义抽取准确率。
- **MCP 实际调用**　[stdio 协议回归](../../scripts/check_mcp.py)启动本地可执行文件。在 `--code` 下检查初始三项代码工具与 `tool.search`，用短语或工具名发现并调用五个图工具，核实调用方向、证据行和去掉文档引用后的失效。无代码权限与 `--code-only` 下均拒绝 `graph.path`。未在用户的常驻桌面客户端注册新服务。
- **已有工具检索质量**　使用[原有 11 组查询](../toolsearch/quality.py)对照主线 `8aa6378` 与 `43cd717`。363 个正例首位为 90 → 91，首页为 96 → 98，98 个负例返回空页为 94 → 94。新增命中是两条 `code.neighbors` 入向调用问题，其余问题的目标排名均未改变。两版的 12 条严格协议质量示例均为 0/12，16 个默认忽略的 Rust 严格检索断言单独运行时也均失败。协议回归通过不能推出一般自然语言工具选择可靠。使用显式工具名或 `memora mcp --code --tool-group graph` 可直接指定所需入口。

## 构建与测试

`43cd717` 已整合主线 `8aa6378`。在 macOS arm64 上使用锁文件完成 release 构建、格式检查、全工作区 Clippy（所有目标，警告视为错误）、JavaScript 语法检查和实际 stdio 测试。默认工作区测试通过 769 项，忽略 17 项。关闭默认功能后通过 573 项，忽略 1 项，仍有现有的死代码警告。单独检查了 runtime 的 `code` 和根包的 `mcp` 最小特性组合。桌面子项目只核对了锁文件和依赖解析，未构建桌面安装包。

## 本地复现

先在当前分支根目录构建，使用固定提交仍可读的本地 Git 仓库。将 `PERO` 和 `GRAPHIFY` 设为相应源码根目录。Graphify 对照运行在 Python 3.13.7，依赖 `networkx==3.7`、`PyYAML==6.0.5`、`RapidFuzz==4.0.1`、`tree-sitter==0.25.2`、`tree-sitter-python==0.25.0`、`tree-sitter-rust==0.24.2` 和 `tree-sitter-go==0.25.0`。不传 `--graphify-source` 时，首个脚本可仅运行 Memora。对照脚本会创建并删除各自的临时 checkout 和数据库。

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
node --check web/evidence.js
cargo build --release --locked --bin memora
bin="$PWD/target/release/memora"
python3 -B eval/graph/evidence.py "$bin" --memora "$PWD" --pero "$PERO" --graphify-source "$GRAPHIFY"
python3 -B eval/graph/evidence_citations.py "$bin" --memora "$PWD" --pero "$PERO" --graphify-source "$GRAPHIFY"
python3 -B eval/graph/evidence_seeds.py "$bin" --memora "$PWD" --pero "$PERO" --expand
python3 -B scripts/check_mcp.py "$bin"
python3 -B eval/toolsearch/quality.py "$bin"
```

如需复现两版排序对照，另在 `3a66b69` 构建并保存旧版，设置 `BASELINE` 为其可执行文件路径。最后一条命令只在已启动受信任的本机模型服务时使用。

```sh
python3 -B eval/graph/evidence_seeds.py "$bin" --memora "$PWD" --pero "$PERO" --baseline "$BASELINE"
python3 -B eval/graph/evidence.py "$bin" --llm-port 11434 --model llama3.1:8b
```
