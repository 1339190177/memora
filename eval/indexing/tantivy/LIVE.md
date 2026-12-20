# CLI 和 MCP 的 Block-Max MAXSCORE 实验

在仓库根目录构建。所有命令使用同一个项目、数据库和 home（可用全局参数
`--project`、`--db`、`--home` 指定）。不加 `--maxscore` 仍走 SQLite FTS5。

```sh
cargo build --release --locked --features maxscore --bin memora
target/release/memora --maxscore code-index --optimize
target/release/memora --maxscore code --limit 12 'your question'
target/release/memora --maxscore mcp --code
```

## 从静态原型到可刷新的索引

* Tantivy 在写入时为每 4096 个连续 rowid 的区间构建内存段。复用
  [对齐版](ALIGNMENT.md) 的 SQLite porter unicode61 分词，导出文档长度、
  rowid 和 8/3/1 加权词频。持久化在同一个 SQLite 库中，仍保留原始 FTS5 索引。
  查询使用[精确块剪枝](PRUNING.md)，没有使用 Tantivy 原生 BM25 或 TopDocs。
* 业务行增删或改变文档映射时，触发器在同一事务中标记并撤销受影响的分片。
  启用开关的刷新只重建这些区间，提交新的随机版本。普通写入也能使旧索引失效。
  按全库文档和词频计算 IDF、长度归一化与块上界，不能把局部分片分数拼起来。
* 读事务固定查询版本。CLI 首次读取两张长度表和查询词的倒排数据。
  MCP 在进程内按需复用当前版本，版本切换时重算。没有缓存问题或搜索结果。
  单项目直接映射的单词 OR 表达式可加速。多项目共享、复杂表达式、自动向量路由、
  未安装或尚有脏分片时走原查询。Git 可见性、图、融合和片段组装共用原实现。
* 用 `MEMORA_INDEX_PROFILE=1` 检查 stderr 中的 `lexical.definition` 和
  `lexical.passage`。区分 `maxscore`、`fallback` 和 `error`。计时轮关闭诊断。

## Pero 实测

在 macOS 上固定 Pero `bab5d8335`，基于 Memora `782e4b9`。同一 release
可执行文件，两个独立库，各自从零运行一次 `code-index --optimize`。5,327
个文件、56,956 个定义、79,885 个片段。原 [48 题](../blind/cases.tsv)
加 [64 题](bilingual.tsv)，中英各 56，观察已有样本的等价性。无向量、翻译和模型重排。

| 端到端墙钟 ms | 每引擎次数 | FTS5 P50 / P95 | MAXSCORE P50 / P95 |
|---|---:|---:|---:|
| CLI 新进程至退出 | 112 | 29.01 / 100.76 | 19.90 / 24.31 |
| MCP 新进程至首个结果 | 112 | 29.75 / 99.31 | 20.25 / 25.06 |
| 上一行中仅首个 RPC | 112 | 22.17 / 91.78 | 12.89 / 17.66 |
| MCP 同进程首遍 | 112 | 20.97 / 94.24 | 9.18 / 13.71 |
| MCP 同进程再跑三轮 | 336 | 20.76 / 91.82 | 9.31 / 13.32 |

冷启动指每题启动独立进程，未清系统页缓存。MCP 含 stdio、initialize、
initialized、tools/list、`code.search(limit=12, full=true)` 和接收首个结果。
每题交换先后顺序，后续三轮再按轮次交换。P95 取最近上秩。常驻 MCP
中位数达到 10 ms 目标，冷启动和热态 P95 仍超过目标。请求中保留 Git、SQLite
业务表、关系扩展、融合排序、片段和返回序列化。

按接口对完整 JSON 排序对象键后取 SHA-256，保留数组顺序。
CLI 两组 112 对及 MCP 冷启动、首遍和三轮热查询全部一致。
目标路径和符号相同且定义行区间相交，Hit@1/5/12 均为 20/34/45（各 112 题）。
单独打开 profile 重放两端，各 112 个定义主查询和 112 个片段主查询使用
MAXSCORE。各另有 100 次片段锚点查询走 FTS5，无加速器错误。

| 构建和空间 | FTS5 | 加 MAXSCORE |
|---|---:|---:|
| 从零构建，秒 | 45.84 | 50.41 |
| 关闭后主库字节 | 954,339,328 | 1,011,658,752 |

单次顺序构建，时间受缓存影响。保留双索引约多 54.7 MiB（6.0%），不含
WAL 峰值和常驻进程内存。另一次从已有 FTS5 库补建 34 个分片，单独计
`refresh.maxscore` 用时 6.08 秒。

在同一批问题上，分别以生产 K（定义 150、片段 600）和无限制堆重放
[持久化读路径](../../../crates/maxscore/src/reader.rs)。与 SQLite
`ORDER BY bm25(...,8,3,1),rowid` 比较，48 题的 1,798,620 个匹配和 64 题的
2,297,041 个匹配，合计 4,095,661 个，rowid 顺序与 f64 位模式逐一相同。
这覆盖本机和该快照的主表达式，不能代替其他编译器和平台上的复核。

## 常驻 MCP 与真实 CLI 写入并行

每库一个存活的 MCP 会话，串行发起搜索，另启 `code-index` 进程写同一个库。
只保留请求发出前和响应返回后写进程都还在的样本。无变更刷新跑完全部问题
需要 FTS5 两次、MAXSCORE 一次。新增文件时每题后穿插查询一个新符号，
下表仅统计原来 112 题。[逐题结果](live/paired.tsv) 记录毫秒、名次和响应摘要。

| 112 题，每组一次 | FTS5 P50 / P95 ms | MAXSCORE P50 / P95 ms | 加速题数 |
|---|---:|---:|---:|
| 无变更刷新期间 | 22.59 / 99.63 | 10.38 / 13.94 | 101 |
| 新增一个 Rust 文件期间 | 21.93 / 97.35 | 10.32 / 14.80 | 93 |

两个引擎在新增期间的 112 题也逐题一致。另一次独立压力测试，始终轮询新符号，
直至写进程退出。FTS5 返回旧结果 398 次、新结果 532 次，MAXSCORE 为 515
次和 474 次。两者各切换一次，未见中间结果或回跳，进程退出后的首次查询
均命中新符号。已命中时该单词探针 P50 为 6.03 / 7.51 ms，FTS5 更快。
这些重复请求只检查版本切换，不能加入原题集统计。

| CLI 墙钟，秒 | FTS5 | MAXSCORE 库 |
|---|---:|---:|
| 无变更，读写重叠 | 2.32、2.58 | 2.69 |
| 新增文件，读写重叠 | 10.05 | 12.63 |
| 修改函数返回值 | 11.07 | 11.22 |
| 再修改，两个库都用普通写入 | 11.05 | 11.31 |
| 无源文件变化，恢复各自原开关 | 2.38 | 2.67 |
| 删除文件 | 11.62 | 11.68 |

单次样本，包含 CLI 启动、扫描、图、提交与关闭。新增时两端的读负载持续时间
不同，不能把整次差值全部归于倒排更新。另一次 profile 中，新增和修改各重建
**2/34 分片、5,773 个文档**，分别 148 和 155 ms。修改时
`refresh.graph` 分别为 8.55 / 8.83 秒，`refresh.commit` 为 0.99 / 1.25 秒。
触发器移除分片的成本计入前面的写入阶段。缩短增量索引应优先分析图更新范围。

新增、修改、普通写入、修复、删除后均比较 112 题和一个探针的完整返回，
565 对全部一致。普通写入后检测到脏分片，开启开关的 MCP 自动走 FTS5，
113 条 P50 回到 20.48 ms；重新运行带开关的刷新后降至 9.74 ms，未重启 MCP。
未测多写者、并行 MCP 客户端、系统断电或清空文件缓存后的物理冷读。
索引维护依赖 Memora 的业务行写入协议，不支持外部直接修改 FTS 虚表。
当前版本的热词倒排会随访问增长，版本切换后重新加载。需要写入性能或磁盘空间
优先时建议保留默认 FTS5。检索密集的单项目常驻进程可以试用开关。

## 复现

Apple M4 Max，macOS 27.3。先在仓库根目录按本文开头构建。脚本只应使用
一次性检出，refresh 和 cutover 会在其中暂时添加一个已暂存的 Rust 文件。
预留多个数据库和 WAL 的空间。每次使用新的空实验目录。

```sh
BIN="$PWD/target/release/memora"
LAB=$(mktemp -d)
git -C /path/to/pero worktree add --detach "$LAB/pero" bab5d8335
cd eval/indexing/tantivy
python3 -B live_report.py "$BIN" "$LAB" build
python3 -B live_report.py "$BIN" "$LAB" benchmark
python3 -B live_report.py "$BIN" "$LAB" audit 2>"$LAB/routes.log"
awk '/lexical[.]/ {print $5,$6}' "$LAB/routes.log" | sort | uniq -c
for cases in ../blind/cases.tsv bilingual.tsv; do
  cargo run --release --locked -- "$LAB/timing/maxscore.db" "$cases" --audit-live
done
python3 -B live_report.py "$BIN" "$LAB" refresh
python3 -B live_report.py "$BIN" "$LAB" cutover
python3 -B live_report.py "$BIN" "$LAB" paired > "$LAB/paired.tsv"
python3 -B live_report.py "$BIN" "$LAB" report
git -C /path/to/pero worktree remove "$LAB/pero"
```

`timing/*.tsv` 保留每次调用。first_call 是 first 的子集。
refresh 的 add 原始记录包含穿插的探针，复算表格时过滤 `id=probe`。
cutover 的写入分段日志在 `$LAB/cutover/*.log`。脚本遇到响应漂移或路由异常时停止。
