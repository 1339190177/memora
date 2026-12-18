# 目录语义和用途摘要能找回 Pero 的漏题吗？

2026-12-18 的结果支持保留默认排序。**同一套新盲测中，Memora 默认初排的文件 Top 1 是 30/40，开启 `--modules` 是 27/40，Augment 是 16/40。** 模块版在 Pero 多找回一个目标函数，Entrix 则少一个。两仓合计的符号 Top 12 持平，文件 Top 5 下降两题。

[逐题排名](results.tsv) · [完整汇总](summary.tsv) · [索引和查询流程](../../docs/architecture.md) · [上一轮评测](../recall/README.md)

## 新盲测

每仓 20 题。F1、F3、F5 表示目标文件在去重后前 1、3、5 位的命中题数。S8、S12 表示路径、函数名、起始行全部命中的题数。0 在逐题排名中表示未进截断范围。Augment 没有同口径的定义坐标。

| 初排 | Pero F1 / F3 / F5 | Pero S8 / S12 | Entrix F1 / F3 / F5 | Entrix S8 / S12 |
|---|---:|---:|---:|---:|
| 默认 | 12 / 13 / 14 | 13 / 13 | 18 / 19 / 19 | 19 / 19 |
| 模块，去掉反馈词 | 10 / 13 / 13 | 12 / 13 | 18 / 19 / 19 | 19 / 19 |
| 模块，含查询反馈 | 11 / 13 / 13 | 13 / 14 | 16 / 18 / 18 | 18 / 18 |
| Augment | 2 / 7 / 8 | — | 14 / 18 / 19 | — |

按每题首位文件配对，默认初排独中 16 题，Augment 独中 2 题，双方都中 14 题，都没中 8 题。模块版与默认版相比，首位新增 2 题，丢失 5 题。单仓每题占 5 个百分点，结论只覆盖这两个快照和题集。

- Pero 的 `dispatch` 和 `_read` 新进符号前 12，但 `quasi_text` 从第 2 掉出前 12。第 9 题虽找对 `_read`，文件从首位降到第 3。单看符号会漏掉文件退步。
- Entrix 的 `_smart_truncate` 从第一掉出前 12，`resolve_budget` 和 `_load_ignore_patterns` 的文件从第一降到第二。关闭反馈词后，这三题的文件回到第一。
- 去掉反馈词的对照保留用途 FTS、目录权重、重名降权和大写常量识别。对照与完整模块版之差衡量第二次 FTS 检索和扩展词加分的联合效果。不能把默认版到模块版的差额全部归给目录向量。

## 按需重排

| 模式 | Pero 首位 | Entrix 首位 | 合计首位 | 合计前三 | 合计前五 | MRR@5 | 重排调用 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 默认检索 | 12 | 18 | 30 | 32 | 33 | 0.781 | 0 |
| 默认检索 + 4B | 7 | 15 | 22 | 33 | 34 | 0.694 | 33 |
| 默认检索 + 35B | 11 | 19 | 30 | 34 | 34 | 0.800 | 33 |
| 模块检索 | 11 | 16 | 27 | 31 | 31 | 0.717 | 0 |
| 模块检索 + 4B | 5 | 15 | 20 | 31 | 31 | 0.633 | 36 |
| 模块检索 + 35B | 9 | 17 | 26 | 31 | 31 | 0.708 | 36 |
| Augment | 2 | 14 | 16 | 25 | 27 | 0.520 | - |

默认检索配 35B 的首位命中总数持平，前三多 2 题，前五多 1 题，两仓合计调用 33 次。4B 在两种模式下都减少了首位命中数。

每次重排最多读取前 8 个源码片段，选一个移到第一，其余保持原顺序。沿用原提示、置信度规则和候选数，不向模型展示用途摘要或答案。文件去重后仍只看前五，因此换首位也可能改变文件 Top 5。

## 旧题复测

[上轮 Pero 题集](../recall/pero.tsv)已用于开发。下列 11 题原来都没进符号 Top 12。表中列出完整模块版的名次，破折号表示未进观察范围。

| 题号 | 目标函数 | 无反馈 S12 名次 | 模块 S12 名次 | 默认 → 模块的文件名次 |
|---:|---|---:|---:|---:|
| 2 | `mix` | — | — | — → — |
| 3 | `name_line` | — | — | — → — |
| 5 | `bend` | — | 11 | — → — |
| 6 | `skin` | — | 8 | — → — |
| 7 | `sort_head` | — | — | — → — |
| 11 | `createAppEventHub` | — | 9 | 2 → 1 |
| 12 | `record_workspace_draft_edit` | 10 | 9 | 4 → 1 |
| 15 | `tool_svg` | 9 | 9 | — → 4 |
| 17 | `page` | — | — | — → — |
| 18 | `request` | — | — | — → — |
| 20 | `sheen` | 9 | 12 | — → — |

**找回 6 道，只有 1 道进入重排池。** 第 11、12 题原先已经找对文件。这 11 道中只有第 15 题新进文件前五。另有原本第 10 的第 1 题 `pick` 掉出前 12。全套 Pero 的符号 Top 12 从 9 增到 14，Top 8 仍为 8，文件 Top 1 从 5 增到 6，Top 5 从 9 增到 11。Entrix 旧题的符号 Top 12 从 20 降为 19。

剩余问题涉及数值限幅、渐变动画、排序悬停、字段修改和 HTTP 非成功响应。相同代码模式在多个模块重复，问题里常缺少页面、组件或业务名。下一轮可先验证如何把第 9 到 12 位的强候选带进重排池，同时保护直达定义和明确的字面量匹配。

## 方法与成本

- 使用 [Pero bab5d83](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 和 [Entrix 17a3c1d](https://github.com/phodal/entrix/tree/17a3c1dd0643696a26cbe036db51b57f680e6151) 的公开源码归档。两套引擎使用相同源码范围，排除工作树改动、会话、题集和答案。按仓库独立检索。
- [抽题器](generate.py)先按路径哈希排序，再从符合条件的生产函数中抽取，排除前两轮用过的路径与函数名组合。本机 Llama 3.1 8B 根据函数生成问题，过滤直接泄露目标名、文件名和依赖未展示代码的问题。两仓各 10 道中文和 10 道英文。[Pero](pero.tsv) 覆盖 20 个此前未抽过的文件。[Entrix](entrix.tsv) 覆盖 17 个文件，其中 3 个各取两个函数，全部文件都曾出现在旧题中。盲测的隔离单位是函数，仓库本身已知。
- 第三轮题集先记录 SHA-256，再用第二轮题目开发，冻结排序后才运行第三轮。脚本复核校验值及重复目标。未因题意或得分删改问题。自动生成的问法有噪声，例如 Pero 第 9 题提到写日志，目标函数里只能确认抛出了异常。指定目标也可能有其他合理实现。
- `previous` 是 e1960bb，`current` 是启用模块的实现，`no-feedback` 由[临时构建脚本](control.sh)清空反馈词。旧题默认和 Augment 结果取自前一轮 `blind`，新题全部重新运行。看过新题分数后只将这套排序改为显式开关。用最终 CLI 的两种模式各回放新旧 80 道初排，文件前五列表和目标符号截断名次与对应实验一致。
- 本机 Qwen3-Embedding-0.6B-Q8_0。Pero 复用 58,663 个片段向量，为 40,675 个定义补用途词项，给 2,997 个文件和 343 个目录生成 3,340 个向量。SQLite `dbstat` 统计相关表和索引约 25.5 MiB。Entrix 的 630 个定义、936 个片段和 61 条模块记录均已覆盖。模块召回复用问题向量。新题 Pero 初排均值约 905 → 1,008 ms，Entrix 约 31 → 35 ms。含 CLI 进程启动，部分测试与其他本机任务并行，时间仅供诊断。
- `none` 不调用聊天模型。4B、35B 分别是 Qwen3-4B Q4_K_M 和 Qwen4-35B-A3B UD-Q4_K_M，按需调用本机模型。Memora 每题取前 12 个定义，排除调用边和历史记录。Auggie 1.3.0-prerelease.202612140912 用 MCP `codebase-retrieval`，等待索引完成确认，剔除中性预热请求，按返回的 `Path:` 顺序去重。未把同一次响应的源码过滤副本重复计分。

## 复算与重跑

从仓库根目录离线复算。汇总脚本按文件列表复核文件排名，符号名次来自运行时校验。

```sh
python3 eval/modules/compare_runs.py | diff -u eval/modules/summary.tsv -
```

重跑需要 Python 3.11+、Bash、公开提交所在的两个仓库及[模型配置](../cost/README.md)。将 `PERO`、`ENTRIX` 设为本地仓库路径，在 19385 启动向量服务。以下函数只向 Memora 传入问题文本，不传目标路径、函数名或行号。

```bash
set -eu
work=$(mktemp -d)
cargo build --release --locked
cp target/release/memora "$work/current"
mkdir "$work/previous-src"
git archive e1960bb | tar -x -C "$work/previous-src"
cargo build --locked --release --manifest-path "$work/previous-src/Cargo.toml" --target-dir "$work/old-target"
cp "$work/old-target/release/memora" "$work/previous"
bash eval/modules/control.sh "$work"

measure() {
    local split="$1" repo="$2" engine="$3" model="$4" mode=base suite=modules
    local flags=(--work "$work" --embedding 19385)
    if [ "$split" = dev ]; then suite=recall; fi
    if [ "$engine" != previous ]; then flags+=(--modules); fi
    if [ "$model" != none ]; then mode=auto; flags+=(--chat "$PORT" --label "$model"); fi
    python3 eval/cost/bench.py "$repo" "$mode" --binary "$work/$engine" \
        --cases "eval/$suite/$repo.tsv" "${flags[@]}" > "$work/$split-$repo-$engine-$model.tsv"
}
for repo in entrix pero; do
    src="$PERO"
    if [ "$repo" = entrix ]; then src="$ENTRIX"; fi
    python3 eval/cost/bench.py "$repo" index --work "$work" --binary "$work/current" --source "$src"
    measure blind "$repo" previous none
    for split in dev blind; do
        measure "$split" "$repo" current none
        measure "$split" "$repo" no-feedback none
    done
done
```

依次启动两个聊天模型，分别设置 `PORT` 和标签 `MODEL`（4B 或 35B）后运行这个循环。

```bash
for repo in entrix pero; do
    measure dev "$repo" current "$MODEL"
    measure blind "$repo" previous "$MODEL"
    measure blind "$repo" current "$MODEL"
done
```

下面的命令需登录 Auggie，会向外部检索服务提供上述固定提交的公开源码。收集命令会覆盖本目录中的逐题结果。

```bash
for repo in entrix pero; do
    src="$PERO"
    if [ "$repo" = entrix ]; then src="$ENTRIX"; fi
    python3 eval/cost/bench.py "$repo" augment --source "$src" \
        --cases "eval/modules/$repo.tsv" > "$work/blind-$repo-Augment-mcp.tsv"
done
python3 eval/modules/compare_runs.py --collect "$work" > "$work/summary.tsv"
cp "$work/summary.tsv" eval/modules/summary.tsv
```
