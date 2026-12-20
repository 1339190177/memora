# Pero 检索与索引性能验收

本目录记录 issues #24、#25、#26 的可重复验收方法。原始数据库、源码副本和私有 trace 留在本机。这里只保存脱敏后的汇总。

[统一脚本](../verify_perf.py) · [词项工作树基准](../lexical_bench.py) · [配对工作台复现](../shared/reproduce.sh) · [路线图 #27](https://github.com/phodal/memora/issues/27)

## BM25 回归测试

[单次匹配和算法对照](bm25.md)记录混合词退化、跨进程并发刷新，以及在合成仓库和真实工作树上复测的方法。

## 本机词项对照

环境：Linux x86_64，4 CPU，release `--locked`。Pero 工作树按提交 `bab5d83356144475b18861f72b718d992dbc7770` 的文件内容重建，规模为 3,307 个源码文件、40,675 个符号、58,663 个正文片段。未启动嵌入模型，因此下列数字是词项首屏，不是混合检索。P50 取中位数，P95 取升序第 ⌈0.95n⌉ 项。SQL 每组 20 次，CLI 每组 10 次。

基线二进制来自改动前的 `main`，候选为同一台机器上的本 PR。两边使用各自新建的空库。有序 Top 12 的路径、符号和起始行在 `AppChatScope`、`readArtifactSnapshot` 与留出自然语言题上保持一致。

### 定义与片段 SQL，P50 / P95，毫秒

| 工作树 | 查询 | 基线定义 | 候选定义 | 基线片段 | 候选片段 |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 棵，主树 | 自然语言词项 | 10.870 / 11.044 | 8.165 / 8.266 | 31.417 / 38.961 | 19.430 / 19.728 |
| 1 棵，主树 | 高频词 | 29.753 / 31.507 | 22.182 / 22.378 | 65.023 / 65.618 | 44.959 / 45.458 |
| 4 棵，主树 | 自然语言词项 | 25.77 / 26.01 | 8.497 / 8.591 | 76.17 / 76.92 | 21.171 / 23.482 |
| 4 棵，主树 | 高频词 | 63.22 / 63.71 | 23.347 / 23.432 | 166.01 / 167.23 | 46.949 / 47.284 |
| 4 棵，关联树 | 自然语言词项 | 25.82 / 25.99 | 8.434 / 8.522 | 76.59 / 77.05 | 16.672 / 16.827 |
| 4 棵，关联树 | 高频词 | 63.39 / 63.79 | 26.020 / 26.138 | 167.46 / 169.35 | 43.775 / 43.980 |

单树和仍持有本地文档的主树走 rowid 直查。关联树用 `code_definition_scope` / `code_passage_scope`，执行计划为 `project=? AND <expr>=?`。4 棵树时，映射行数不再随工作树数量放大。

### CLI 词项首屏，P50 / P95，毫秒

CLI 含进程启动，只用于同机相对比较。

| 场景 | 查询 | 基线 | 候选 | 样本 |
| --- | --- | ---: | ---: | ---: |
| 1 棵主树 | `AppChatScope` | 89.44 / 141.99 | 80.27 / 81.08 | 12 / 10 |
| 2 棵，主树 | `AppChatScope` | 126.95 / 186.47 | 80.84 / 123.00 | 10 |
| 2 棵，关联树 | `AppChatScope` | 126.81 / 128.99 | 见 4 棵关联树 | 10 |
| 4 棵，主树 | `AppChatScope` | 186.01 / 195.20 | 80.77 / 82.50 | 8 / 10 |
| 4 棵，关联树 | `AppChatScope` | 186.25 / 210.00 | 90.96 / 146.84 | 8 / 10 |

关联树打开仍全部命中解析缓存。候选 4 棵树的三次关联索引分别为 5.296 s、5.608 s、5.747 s，`blob_hits=3307`。

## 中文扩展预算

固定 300 ms 采纳预算保持不变。调度改为：

1. 等待译文不超过 300 ms 采纳预算，截止后不再阻塞。
2. 译文若已到达，即使只剩不到 25 ms 或略过截止时刻，也继续英文检索和融合。
3. 英文检索和融合一旦完成，保留已排序结果，不再因为墙钟越过 300 ms 而回退到首屏。

单元测试覆盖临界剩余时间、截止后已到达的译文、截止后不再等待，以及原有的首位保护和可见性复核。本环境没有 OPUS-MT 权重，因此没有重跑 200 次中文工作台请求。完整配对仍走 `reproduce.sh`。

## 冷启动计量

`MEMORA_INDEX_PROFILE=1` 现在额外记录：

- `batch.tokens`：按 brief / module / body 以及 cpu / primary 统计输入 token 和去重后的 copies
- `batch.infer`、`batch.wait`、`batch.retry`
- `query.tokens`、`query.encode` 字节数
- `query.expand.translate`、`query.expand.lexical`、`query.expand.verify`、`query.expand.fuse`、`query.expand.skip`

默认批次仍按到达顺序和原字节预算装填。先前的同优先级向前装填没有空库完整就绪对照，因此没有改默认分批。表示文本、RRF 参数和默认模型没有改。本环境没有 llama-server 与 GGUF，因此没有报告完整就绪秒数、token/s 或 CPU/GPU 分工。有模型的机器应再跑空库、仅探针、持续查询三组配对。

## 复现

```sh
python3 eval/indexing/verify_perf.py
cargo build --release --locked
python3 eval/indexing/verify_perf.py --lexical --binary target/release/memora --source "$PERO"
```

有模型时再设置 `BEFORE`、`AFTER`、`PERO`、`SERVER`、`MODEL`、翻译变量、`RAW` 和 `OUT`，执行 `bash eval/indexing/shared/reproduce.sh`。需要 1、2、4 棵工作树时，给 `schedule.py` 加上 `--worktrees --linked-trees 4`。
