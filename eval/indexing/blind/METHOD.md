# Pero 同题测试方法

## 题目与证据

固定 [Pero bab5d833](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770)，文件树 `04d0e527e81ff14d95f33ab86a3f6d4d9285acd2`。共 6,171 个跟踪文件。Memora 使用干净的本地克隆和独立数据库，Auggie 只收到该公开提交的导出副本和查询文本。两端自己决定哪些文件可索引、哪些文件参与排序。计分保留测试、文档和其他所有返回文件。

[抽样程序](draw.py)用 `f63081c` 的结构索引枚举 12–75 行的非测试函数，按固定盐与路径、名称、行号的 SHA-256 排序。排除上一轮 100 题、两组各 40 个 Go 样本以及[预跑](pilot/cases.tsv)中的目标路径。每题取不同文件。Rust、JS/TS、Python、Go 各 12 题，每组中英文各 6 题。此方法要求 Memora 旧版能解析目标，测量条件是已有源码符号上的自然语言定位，无法代表未解析源码或纯文档的召回。

本地 Qwen4-35B-A3B UD-Q4_K_M 只接收单个函数体和[出题提示](../../cost/generate.py)，不接收答案路径、排名或其他检索结果。llama-server b12973 关闭 reasoning，沿用生成脚本的请求别名，温度 0.2，种子 42、43。过滤函数名、文件名、重复或不完整的问题。生成模型可能误判业务场景，其他文件也可能给出合理答案。目标只有生成题目所依据的那一处文件。正式题集在两个引擎执行前冻结于 `ca8f5d1`，SHA-256 为 `0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67`。没有以得分为依据替换题目或调参。

## 计时与计分

- 本机 Apple M4 Max，64 GB。每个引擎用一个常驻进程，预热一次仓库布局查询后同序串行执行各题一次。Memora 用 release 工作台，等待 ready，Qwen3-Embedding-0.6B Q8_0、常驻矩阵、自适应路由与本机中译英。计时包含本机 HTTP、`code_search(limit=12, bilingual=true)` 和有票据时的 `code_expand`。不接受 stale、offline、纯字面或缺失语义的响应。
- Auggie CLI `1.3.1-prerelease.202612172328`（`9ea2ddfe`）通过 stdio MCP 调用 `codebase-retrieval`。等待工作区索引完成标志。计时含云端和网络往返。两边均不计启动、建索引和预热时间。两组进程时间有重叠，本地测试与建索引也有重叠。延迟描述这次端到端体验，不能分解成纯检索算法耗时。
- 以响应中路径第一次出现的顺序去重，保留原始输出长度，不补齐文件。每题仅一个参考文件，所以 Recall@K 等同于目标文件进入前 K 的比例。文件首位命中率等于 Recall@1。排名 0 表示返回列表没有该文件。[原始数据](integrated.tsv)的 symbol12 是 Memora 内部符号名、首行和路径同时匹配的原始位置。Auggie 返回片段，未比较符号。P50 取中位数，P95 取排序后第 ceil(0.95 × N) 项。每个 12 题的小组 P95 即最大值。
- [诊断](probe.py)单独重开工作台，核对目标定义是否在库，并对漏题做四次独立查询。hybrid12 重放原配置，hybrid50 放宽返回上限，original50 关闭翻译，lexical50 仅词法。数字为去重后的文件名次。扩大上限也可能改变内部候选与排序，不能直接将新排名当成原始隐藏名次。原始成绩不因重放而改写。

## 复核与重跑

只复核已存数据需要 Python 3.12 或更高版本。在仓库根目录执行以下命令。

```sh
B=eval/indexing/blind
python3 "$B/score.py"
python3 "$B/score.py" "$B/pilot"
```

实测需已登录的 Auggie CLI、本地 Pero Git 仓库、llama-server、Qwen3 权重和本地中译英模型。先设置 PERO、SERVER、MODEL、MEMORA_MT_PYTHON 与 MEMORA_MT_ZH_EN 的绝对路径。以下命令会将公开仓库副本交给 Auggie，另建工作目录保存结果。用冻结 TSV 重放可避开模型生成差异。

```sh
set -eu
B=eval/indexing/blind
d=$(mktemp -d)
rev=bab5d83356144475b18861f72b718d992dbc7770
mkdir "$d/auggie"
git -C "$PERO" archive "$rev" | tar -xf - -C "$d/auggie"
git -C "$d/auggie" init -q
git -C "$d/auggie" add -f .
test "$(git -C "$d/auggie" write-tree)" = 04d0e527e81ff14d95f33ab86a3f6d4d9285acd2
cargo build --locked --release --bin memora
sha=0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67
cp "$B/cases.tsv" "$d/"
mkdir "$d/pilot"
cp "$B/pilot/cases.tsv" "$d/pilot/"
python3 "$B/run.py" --cases "$d/cases.tsv" --sha "$sha" --label auggie \
  --archive "$d/auggie" --out "$d/auggie.tsv"
python3 "$B/run.py" --cases "$d/cases.tsv" --sha "$sha" --label integrated \
  --source "$PERO" --model "$MODEL" --server "$SERVER" --binary target/release/memora \
  --folder "$d/data" --out "$d/integrated.tsv"
python3 "$B/score.py" "$d"
python3 "$B/probe.py" --data "$d" --folder "$d/data" --binary target/release/memora \
  --server "$SERVER" --out "$d/probes.tsv"
```
