# Pero 上的 Tantivy Block-Max WAND 与 SQLite FTS5

[P0–P1 复测](LATENCY.md) 对比主线与优化版的增量图更新、真实 CLI、常驻 MCP 和刷新期间的排序。

[真实 CLI 和 MCP](LIVE.md) 记录 MAXSCORE 的冷启动、增量建索引、并发刷新与逐题一致性。

[10 ms 目标复测](TEN_MS.md)继续拆分 Git 启动、图查询重复编译和真实 MCP 耗时。

[完整搜索耗时分解与优化](PIPELINE.md)记录 Git 可见性、SQLite 延迟回表、融合和图扩展的开销，并核对 112 题的完整返回内容与名次。

[块剪枝实验 · 精确 Block-Max WAND 与 Block-Max MAXSCORE](PRUNING.md)沿用整行 BM25，包含同布局全扫、不同 K、两套题的逐项核对和内存成本。

> 后续[分词与整行评分对齐实验](ALIGNMENT.md)已恢复前五命中。下文保留 b308141 原生 WAND 实验，包含当时的建议和存储对照。要复跑下文的三组检索和四组存储，请使用该提交。当前代码默认跑六组检索，旧数据仍可用当前 report.py 读取。

**建议保留 FTS5 作为默认检索。** 在这组自然语言定位题上，Tantivy WAND 的完整搜索中位耗时降低 42%，但前五文件少命中 5 题，前五目标符号少命中 7 题。Tantivy 同索引全量评分的纯检索更快。优先解决字段评分和分词差异，再判断是否值得引入第二套索引。

## 结果

Memora 基线 `7a9d648`，SQLite 3.54.1，Tantivy 0.27.0，Apple M4 Max，Rust 1.100.1 release。使用 [Pero bab5d833](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 和[冻结题集](../blind/cases.tsv)。共 49,336 个定义、72,265 个片段，48 题各有一个源文件和目标符号。中英文各 24 题，Rust、JS/TS、Python、Go 各 12 题。历史题集用于配对回放，不代表新盲测或其他仓库。

| 模式 | 主查询 P50 / P95 ms | 完整搜索 P50 / P95 ms | 目标文件进入主候选 | 文件 @1 / @5 / @12 | 符号 @1 / @5 / @12 |
|---|---:|---:|---:|---:|---:|
| SQLite FTS5 | 19.738 / 44.669 | 50.146 / 87.869 | 40/48 | 16 / 25 / 26 | 9 / 12 / 14 |
| Tantivy WAND | 1.418 / 4.385 | 29.134 / 30.868 | 35/48 | 10 / 20 / 23 | 2 / 5 / 10 |
| Tantivy 全量评分 | 0.461 / 0.827 | 28.966 / 30.718 | 35/48 | 10 / 20 / 23 | 2 / 5 / 10 |

- 主查询复用 Memora 的 OR 表达式，定义取前 150，片段取前 600。计时为两次返回行 ID 的耗时之和，含引擎查询构造，不含公共文本预处理、额外锚点或 SQLite 业务表联接。目标文件出现在任一列表即算进入主候选。
- 完整搜索单独计时，调用 `CodeIndex::search(query, 12, false, &[])`。FTS5 用原数据库和原 SQL。原型只替换定义和片段的词法候选（含锚点），按行 ID 回到 SQLite 校验项目和加载必要正文。共同保留可见性检查、其他召回和融合排序。未启用向量、翻译服务或模型重排。这里不含 CLI/MCP 启动与传输，不能直接和[历史集成结果](../blind/README.md)比。
- 每题按轮次轮换执行顺序，先暖机一轮，随后每种模式 6 轮共 288 次。P50 取中位数，P95 取向上取整的第 95 百分位。命中只按 48 个不同问题计一次，6 轮排名检查一致。文件按返回的前 12 个符号首次出现去重，符号要求路径和名称相等且行区间重叠。空排名表示未返回。单目标下 Hit@K 等于 Recall@K。
- 按逐题完整搜索中位数，WAND 有 45 题更快。中文 P50 从 30.26 降到 29.11 ms，文件 @5 从 8 降到 6。英文从 65.02 降到 29.24 ms，文件 @5 从 17 降到 14。对比 FTS5，WAND 前五新增 #40，丢失 #25、26、27、38、39、44。其中 #25、38、39 的目标文件已经掉出两个主候选列表。#26 仍有候选，最终从第 1 降至第 8。
- [逐轮数据](results/query.tsv)中的 def_rank 和 passage_rank 是两张表分别按文件去重后的排名，rank 是最终文件排名，symbol_rank 是最终符号排名。

### 剪枝是否实际生效

[Block-Max WAND 论文](https://research.engineering.nyu.edu/~suel/papers/bmw.pdf)描述了利用倒排块分数上界跳过低分候选的方法。[原型](src/wand.rs)在同一索引上使用相同的布尔查询。WAND 模式将带权单词展开成扁平并集，按分数收集 TopDocs。全量模式用恒等的 tweak_score 收集器，遍历匹配项，不下传竞争阈值。两条遍历路径的实现也有差异，耗时差不能解释为某一条判断指令的成本。

[独立插桩](probe.py)只改临时复制的 [Tantivy 源码](https://github.com/quickwit-oss/tantivy/blob/67889269cae67063c372bc236b102d632a021568/src/query/boolean_query/block_wand_union.rs)，不参与计时。[计数](results/probe.tsv)显示，48 题完整搜索中共进入多词 Block-Max WAND 96 次。块上界不足时推进游标 104,948 次，实际评分 250,725 个 pivot。推进次数不等于跳过的文档数。另两组没有调用该函数。短语和 AND 锚点允许走普通布尔路径。

[逐次核对](results/verify.tsv)中 WAND 与全量评分的主查询候选集合 288/288 一致。定义在 #35 上有顺序差异，片段在 9 题上有顺序差异。完整搜索序列化返回值 288/288 一致。此次跨引擎召回损失无法归因于剪枝。两边均用 8、3、1，但 [FTS5 先加权词频](https://www.sqlite.org/fts5.html#the_bm25_function)，原型对各字段独立 BM25 得分做 boost。分词器也从 porter unicode61 变为 SimpleTokenizer、小写和英文词干。尚未单独消融两项影响。

[Lucene 的分析](https://www.elastic.co/search-labs/blog/more-skipping-with-bm-maxscore)指出，多词或较大 K 时 WAND 的逐条处理成本可能超过跳过候选的收益。可用不同 K、查询长度和更大索引测试这一解释，并与 Block-Max MAXSCORE 比较。当前实验只覆盖 Memora 的既定 K。

### 索引速度与空间

| 存储策略 | 构建中位数 s | 文档/秒 | 持久文件 MiB |
|---|---:|---:|---:|
| FTS5 保留文本（现状） | 1.559 | 77,987 | 138.84 |
| Tantivy 保留文本（LZ4） | 2.161 | 56,266 | 51.96 |
| FTS5 contentless | 1.056 | 115,110 | 40.47 |
| Tantivy 只存索引和行 ID（检索原型） | 2.098 | 57,949 | 21.18 |

[四轮重建](results/build.tsv)轮换顺序。两端从同一批已规范化的 symbol、path、body 构建，含词位。FTS5 使用 WAL、单事务和 optimize。Tantivy 每表一个索引，单写线程，128 MiB 写入预算，提交、合并至单段并清理。时间包含创建和收尾，排除源码解析、语料读取、图与向量构建。报告关闭后的文件逻辑大小，不含临时峰值。SQLite 两种策略各含约 6.90 MiB 可复用空闲页，未执行 VACUUM。四种配置只用于比较建库，查询采用现有保留文本的 FTS5 与只存索引的 Tantivy。原型仍保留源 SQLite 库，不能把表中空间差当成安装后的净节省。

## 复跑

在 Memora 仓库根目录执行。需要一个位于上述提交的干净 Pero 检出目录。运行期间保持源码与快照不变。仅支持新建、单项目、不共享 FTS 文档的索引。只读引擎未实现增量同步、多项目隔离、故障恢复或在线写入。本实验不覆盖冷启动和并发写入。

```sh
PERO=/absolute/path/to/pero
LAB=$(mktemp -d)
cargo build --locked --release --bin memora
target/release/memora --home "$LAB/home" --db "$LAB/source.db" --project "$PERO" code-index --optimize
cd eval/indexing/tantivy
cargo test --release --locked
cargo build --release --locked
target/release/memora-wand-bench "$LAB/source.db" ../blind/cases.tsv "$LAB/runs" 4 6 > "$LAB/run.jsonl"
python3 report.py "$LAB/run.jsonl" "$LAB/archive"
python3 probe.py "$LAB/source.db" ../blind/cases.tsv > "$LAB/probe.tsv"
```

只复核已提交数据可直接在本目录运行 `python3 report.py results`。实验 crate 独立锁定依赖，只有显式启用 memora-code 的 lexical-bench feature 才会编译候选替换入口。默认构建不依赖 Tantivy。插桩脚本从 Cargo 本地缓存复制指定版本，用临时构建目录离线编译。
