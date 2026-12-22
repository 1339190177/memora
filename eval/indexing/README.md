# Pero 项目自动索引与查询

[文件证据聚合与前五回退](files/README.md)增加 24 道独立文件题，在同预算下分别核对三个集合的文件和符号命中。

[语义竞争与全量切换](continuity/README.md)在相同的候选和语义名次下，比较短名单排序对部分预算、起点和全量边界的影响。

[未嵌入符号的词法保护](lexical/README.md)对比全局衰减和逐符号保护，统计相同预算下的命中得失与相邻预算间的名次变化。

[部分索引的候选融合与排序稳定性](stability/README.md)跟踪目标向量从可用到最终返回的各阶段名次，比较相同预算下的逐题得失。

[分阶段混合调度](hybrid/README.md)用 Pero 两套题逐题对比文件优先、Graph 和混合策略，检查中段收益和末段回退。

[符号优先级和双留出集回放](priority/README.md)在相同追加时间和 token 预算下比较文件 PageRank、跨文件轮转和符号级排序。

[常驻向量矩阵的容量与回退](matrix.md)对比 macOS 和 Docker CPU 跨过 65,536 行时的查询 P95、峰值 RSS 和有序结果。

[Pero 双留出集的部分索引消融](partial/README.md)记录文件与精确符号的召回曲线、候选缺失、排序损失和逐题差异。

[Docker CPU 下的组批对照](embedding-budget.md)比较真实 llama-server 的前台检索 P95、后台吞吐与积压清空时间。

[SDK 在 Docker 中的预热、持久恢复与 40 题回放](sdk-readiness.md)记录无模型路径，并说明工作台主端点调度的验证范围。

[Tantivy 与 SQLite FTS5 对齐实验](tantivy/ALIGNMENT.md)记录分词、整行 BM25、Block-Max WAND 和逐题消融结果。

[函数行为摘要与检索评测](behavior/README.md)对照同一批 Pero、RepoQA 和 ContextBench 查询的文件排名、符号定位、延迟与索引体积。

[新一轮 Pero 独立盲测](blind/README.md)对比 Memora 和 Auggie 的端到端延迟、文件首位命中率和前五召回，并逐题核查漏召回。

[完整范围上的检索与增量优化](expanded/README.md)比较候选裁剪、跨语言排序和连续保存。[首轮三项 P0 实测](p0/README.md)包含新增 Go、Markdown 和 SQL 以及限制回原范围的对照。下文保留扩展范围之前的实验数据。

在 Apple M4 Max（16 核 CPU、40 核 GPU、64 GB 内存）上用 release 工作台、本机 llama-server b12973 和 Qwen3-Embedding-0.6B Q8_0 测量。所有实验在[同一 Pero 提交](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770)的独立 Git 副本上执行。6,171 个跟踪文件中有 3,307 个受支持源码文件、40,675 个符号、3,340 条文件和目录摘要、58,663 个正文片段。索引库与个人记忆库分离。

- [完整复盘，从 Auggie 冷启动到本地调度与召回取舍](../../docs/pero-indexing-retrospective.md)
- [首屏、多工作树、中文预算与冷启动计量的统一验收](perf/README.md)
- [双路检索共享、工作树复用、Trigram 分段和调用表索引对照](shared/README.md)
- [四项优化的工作台对照、增量一致性与子串检索](combined/README.md)
- [按覆盖率对比查询、召回和总索引耗时](scheduling.md)
- [渐进就绪与延迟预算的消融计划](progressive.md)。这里没有新的召回或吞吐实测。
- [性能剖析、SQL 与常驻矩阵](performance.md)
- [按需正文精排对照](refinement.md)
- [此前全量正文工作台](legacy.md)和 [Auggie 冷启动](auggie/README.md)是独立的历史实验。本次未调用 Auggie。

## 打开项目后何时能用

空索引启动时，只对跟踪且通过 Git 忽略规则的文件做字面量回退。Tree-sitter 解析和 SQLite 全文索引提交后可查定义、片段和关系。随后生成符号和模块的短表示向量。正文已可供词项查询，只有需要的片段才生成正文向量。没有启动本机模型时，前两步仍可用。

以下是同一次[剖析运行](default/profile.tsv)从启动工作台计时的里程碑。探针均查 `AppChatScope`，验证返回 `crates/pero-contracts/src/app_chat.rs:6`。时间包含查询响应。首次命中一个精确标识符不能证明其他问题已经有完整的语义覆盖。

| 里程碑 | 累计秒 |
| --- | ---: |
| 字面量匹配行返回 | 0.092 |
| 结构与词项查询返回 | 3.237 |
| 首次混合查询返回 | 3.878 |
| 全部符号及模块覆盖，另含探针请求的 8 个正文向量 | 97.897 |
| 单独运行 `code-index --embed` 生成全部正文及模块向量 | 862.250 |

[全正文进度](default/full.tsv)来自另一次空库启动。两种策略工作量不同。自动索引共 44,015 个摘要引用，按实际输入去重为 43,662 条向量。全正文对照为 58,663 个片段和 3,340 个模块。此前约 20 分钟的旧版工作台也采用全正文策略。

## 设备与复用

在较早的同版本双设备、仅主设备、仅主设备、双设备四轮对照中，双设备平均 98.39 秒，仅主设备 99.49 秒。每次都含同一探针。CPU 承担约 17% 的输入，整体耗时差仅约 1.1%。每个配置两轮，不能用分担的条数推算加速比。[各轮时间和设备采样](default/timings.tsv)包含整机 GPU 利用率，其他应用也可能贡献负载。

[热启动和更新](default/updates.tsv)中，重开用了 0.56–0.60 秒，重新绑定同仓库工作树用了 4.87–5.37 秒，均无重复推理。测试逐一核对共享输入 ID，在副本改一处字段，确认仅副本更新。再把该文件加入副本的 `.gitignore`，下次查询已隐藏它，轮询后数据库移除对应文件。原工作树仍可查到原文。共同仓库、数据库、权重、表示版本和完整模型输入一致才可共享向量。独立 clone 之间不共享。

## 计分与复现

[第一组](../cost/pero.tsv)、[第二组](../recall/pero.tsv)、[第三组](../modules/pero.tsv)共 60 题，作为开发集。新增[留出集](pero.tsv)共 40 题，中文和英文各半，目标文件与开发集不重合。[生成脚本](holdout.py)使用本机模型，标签来自同一提交的源码位置。它是单仓库自动构造的目标定位测试，未做人工多答案标注。标签已对照索引验证。40 题文件的 SHA-256 为 `1b5633ab30fad1cceec8377cdae846f23ec8ea95b5b8b74771bad3413fcaf6d1`。

每次取前 12 个符号，按返回顺序将文件去重后取前 1 或 5 个。符号要求相对路径、限定名末段和定义起始行同时相符。未命中名次记 0。端到端计时包含序列化和结果读取。P50 取中位数，P95 取升序第 ⌈0.95n⌉ 项。CLI 与工作台 HTTP 计时分列，不混合。早期版本的[原始计分](default/scores.tsv)与[逐题名次](default/ranks.tsv)用于追溯，当前性能看上方分阶段实验。

在仓库根目录用可信的本机程序与模型运行，确保 18885 端口空闲。命令会在临时目录创建 Git 副本和新数据库。不要将包含源码的临时库上传。将以下变量替换为本机路径。

```sh
cargo build --release --locked
python3 eval/indexing/bench.py --source "$PERO" --server "$SERVER" --model "$MODEL" --score
python3 eval/indexing/bench.py --source "$PERO" --server "$SERVER" --model "$MODEL" --during-open --suite previous
python3 eval/indexing/bench.py --source "$PERO" --server "$SERVER" --model "$MODEL" --full-control
```
