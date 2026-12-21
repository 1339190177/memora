# 完整提交修订图内存 · Pero

基线为 `bfc80c1`，两次优化均使用同一分支的 Memora release CLI、Apple M4 Max / 64 GiB、Pero
提交 `bab5d83356144475b18861f72b718d992dbc7770`。每次冷启动使用独立的空 SQLite 数据库和
Memora home，包含源文件读取、解析、关系解析、完整修订图构建和架构投影，无模型调用。

## 对照结果

| 版本 | 总耗时 | 峰值 RSS (MiB) | 峰值 RSS (GiB) |
| --- | ---: | ---: | ---: |
| 基线 | 31.831 s | 2,466.89 | 2.41 |
| 第一轮优化 | 34.022 s | 1,578.73 | 1.54 |
| 第二轮优化 | 35.480 s | 1,487.98 | 1.45 |
| 第二轮优化（独立冷启动复测） | 33.741 s | 1,496.73 | 1.46 |

峰值 RSS 减少 978.91 MiB（39.7%），耗时增加 3.649 s（11.5%）。RSS 采用 macOS
`/usr/bin/time -l` 的 maximum resident set size，耗时采用外部进程单调时钟。
独立复测峰值下降 39.3%，耗时增加 6.0%，架构输出同样逐字节一致。

## 阶段内存

使用 `MEMORA_INDEX_PROFILE=1` 记录阶段时间，同时约每 15 ms 采样 Memora 进程 RSS。
以下是各阶段的采样峰值，包含此前仍存活的数据，不能相加或直接解释为单一对象的分配量。

| 构建阶段 | 基线 RSS (MiB) | 优化后 RSS (MiB) |
| --- | ---: | ---: |
| 源文件解析与原始图准备 | 1,305 | 948 |
| 临时 SQLite 索引 | 1,601 | 991 |
| 关系解析 | 1,814 | 1,128 |
| 读取解析后的关系映射 | 2,296 | 1,353 |
| 回填 / 输出最终完整图 | 2,467 | 1,488 |
| 架构目录投影与社区发现 | 2,325 | 1,488 |

基线的解析对象、原始 `RevRelation`、内存 SQLite 和 Rust 关系映射在回填前同时存在。
前两轮优化调整了这些对象的生命周期及表示方式。

- 延迟生成原始关系，完成解析后按文件直接输出最终关系，并及时释放解析对象。
- 大型修订图的临时 SQLite 数据库使用磁盘支持的临时存储，页缓存目标为 32 MiB。
- 关系映射对稳定 ID、关系类型、调用名等重复字符串做驻留，使用数值键和目标 ID。
- 进程内解析缓存同时受条目数和约 64 MiB 估算堆内存限制，持久化解析缓存通过借用序列化。
- 完整图缓存打包先检查原有关系预算，避免对超限图构造临时打包数组和字符串表。

新增的临时磁盘 I/O 与缓存估算带来冷启动耗时增长。优化后仍需保存全部解析证据来运行
全局链接器，并在返回前物化完整修订图，这两部分是剩余内存的主要来源。

## 正确性与回归

两个版本的 `code architecture --head ... --format json` 输出逐字节相同。4,554 个文件、
84,326 个符号、1,150,761 条修订关系、341 个目录和 39 个社区完全一致。另使用各自数据库
导出完整 NDJSON snapshot，1,378,253 行、约 372 MiB 的两份文件通过 `cmp`；SHA-256 均为
`5bf9fee03dea7d7d0a6af1612909f1b77fde7f70c5fbc13a6d570e6d55bcda2e`。

193 个 memora-code 单元与集成测试通过（1 个原有 ignored），包括关系、图操作、语义 diff
及解析缓存预算回归。CLI release 构建、Clippy、格式检查和 Desktop 编译检查通过。

## 复现

在基线和优化版本分别构建 release CLI，并为每次测量选择不同的新目录。

```sh
cargo build --release --locked --bin memora
mkdir -p "$RUN/home"
MEMORA_INDEX_PROFILE=1 /usr/bin/time -l target/release/memora \
  --project "$PERO" --db "$RUN/memora.sqlite" --home "$RUN/home" \
  code architecture --head bab5d83356144475b18861f72b718d992dbc7770 \
  --format json > "$RUN/architecture.json" 2> "$RUN/profile.log"
target/release/memora --project "$PERO" --db "$RUN/memora.sqlite" --home "$RUN/home" \
  code snapshot --head bab5d83356144475b18861f72b718d992dbc7770 \
  --format ndjson --output "$RUN/snapshot.ndjson"
```

分别对架构 JSON 与完整 NDJSON 执行 `cmp`。snapshot 在冷启动架构测量结束后单独导出，
导出峰值属于另一项工作负载。
