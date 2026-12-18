# 按需重排序与跨仓库盲测

**35B 按需重排在 Memora 的 80 道旧题中少调用 17 次，文件 Top 1 从 62 降到 61。在 Pero 与 Entrix 的 40 道新题中少调用 10 次，Top 1 保持 25。** 换到 4B 按需模式，新题命中 27 题，旧题仅命中 51 题。建议在重视准确率时保留 35B，资源有限时试用 4B。按需模式只决定是否调用当前配置的聊天模型，模型选择由用户控制。

[逐题排名](results.tsv) · [Augment 排名](auggie.tsv) · [汇总指标](summary.tsv) · [35B 独立计时](timing.tsv)

## 新题对照

每仓 20 道题，主指标为首个文件是否命中。Top 3、Top 5 和 MRR@5 汇总两仓的 40 道题。

| 配置 | Pero Top 1 | Entrix Top 1 | 总 Top 1 | Top 3 | Top 5 | MRR@5 | 聊天调用 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 初排 | 9 | 10 | 19 | 27 | 31 | 0.593 | 0 |
| 1.7B 全量 | 10 | 13 | 23 | 28 | 31 | 0.650 | 40 |
| 1.7B 按需 | 10 | 13 | 23 | 28 | 31 | 0.650 | 30 |
| 4B 全量 | 11 | 13 | 24 | 29 | 31 | 0.674 | 40 |
| 4B 按需 | **12** | **15** | **27** | 29 | 31 | 0.711 | 30 |
| 35B 全量 | 11 | 14 | 25 | 29 | 31 | 0.682 | 40 |
| 35B 按需 | 11 | 14 | 25 | 29 | 31 | 0.682 | 30 |
| Augment | 7 | 13 | 20 | 24 | 28 | 0.565 | — |

- 35B 按需与 Augment 同时命中 17 题。只有 Memora 命中的是 Pero 第 6、7、13、15、18 题和 Entrix 第 1、5、10 题。只有 Augment 命中的是 Pero 第 11 题和 Entrix 第 17、19 题。4B 按需比 35B 又命中 Pero 第 5 题和 Entrix 第 19 题。4B 对 Augment 的独占命中为 9 比 2，双侧精确 McNemar 检验 p ≈ 0.065。这里对比了多个配置，题量有限，领先只适用于本次样本。
- Pero 第 15 题定位会话制品请求的作用域。初排首位是生成的协议类型，35B 把第 4 个文件 `session_artifact.rs` 提到首位。第 11 题问绘制流程图时如何确定颜色，初排和 Augment 都找到 `model_router/draw.rs`，35B 错提了 `agent_overview.rs`，4B 错提了 `chart-model.ts`。4B 按需比全量多中的 3 题来自跳过错误的改排，分别为 Pero 第 7 题和 Entrix 第 14、16 题。
- 两仓第 3 题都直接包含目标函数名。去掉两题后，4B 按需、35B 按需和 Augment 分别命中 **25、23、18 / 38**。再剔除带有与函数同名的普通单词 `menu` 和 `report` 的两题，以及 Pero 第 7 题的内嵌 Rust 测试，结果是 **22、20、17 / 35**。两次筛选只用于检查题目质量对结果的影响。
- 文件 Top 5 从初排到各重排配置都为 31/40。35B 按需漏掉的 9 题中有 6 题的目标函数连前 12 个符号都没进。下一步应优先检查候选召回。严格按符号和行号计分，初排首位 15/40，4B 和 35B 按需均为 21/40。Augment 的路径结果只参与文件级比较。

## 在 Memora 上复测准确率

前 32 题用于选择阈值。后 48 题包含上轮 32 题和 16 道补充题，单列方便查看开发集以外的表现。

| 配置 | 开发集 Top 1 / 32 | 其余 Top 1 / 48 | 总 Top 1 / 80 | Top 3 | Top 5 | 聊天调用 |
|---|---:|---:|---:|---:|---:|---:|
| 初排 | 18 | 27 | 45 | 69 | 72 | 0 |
| 1.7B 全量 | 20 | 26 | 46 | 69 | 72 | 80 |
| 1.7B 按需 | 21 | 27 | 48 | 69 | 72 | 63 |
| 4B 全量 | 21 | 28 | 49 | 70 | 72 | 80 |
| 4B 按需 | 23 | 28 | 51 | 70 | 72 | 63 |
| 35B 全量 | 29 | 33 | 62 | 71 | 72 | 80 |
| 35B 按需 | 29 | 32 | 61 | 70 | 72 | 63 |

35B 按需少中的第 52 题询问如何处理空的冲突分组。初排首位 `Selection` 的余弦相似度领先约 0.068，按需模式跳过了模型，正确文件排第 4。全量模式将第 6 个符号 `Studio::shelf_pages` 提到首位。高向量分有时偏向数据声明。三种模型在所有实际再次调用的题目上选择的编号都与全量模式一致。

## 成本

Memora 的 35B 主评测期间，同一本机服务收到了其他进程的请求，原始平均值为全量 3,456 ms、按需 3,996 ms，保留在汇总文件中。为测量时延，等所有索引完成后，在独立端口重启同一模型，先跑按需再跑全量。两种模式共 160 行结果逐项匹配主评测，服务日志恰好有 143 个请求。下表使用[独立计时](timing.tsv)，输入量取自 llama.cpp 的 `prompt eval time` 记录。

| Memora 80 题 | 平均耗时 | 中位耗时 | 输入 token | 调用 |
|---|---:|---:|---:|---:|
| 35B 全量 | 1,730 ms | 1,730 ms | 134,281 | 80 |
| 35B 按需 | 1,360 ms | 1,613 ms | 104,667 | 63 |

按需模式平均耗时下降 21.4%，输入 token 减少 22.1%。多数问题仍会调用模型，中位耗时仅下降 6.8%。跳过调用不会释放常驻模型占用的内存。

在 Pero 的 20 道题上，全部向量已建好，初排平均 891 ms。下表计入初排和 CLI 进程启动。Augment 通过常驻 MCP 进程查询，平均 2,577 ms，中位数 2,431 ms，网络和服务端成本无法拆分。

| 模型 | 全量平均 | 按需平均 | 按需中位数 | 平均耗时降幅 |
|---|---:|---:|---:|---:|
| 1.7B | 1,261 ms | 1,144 ms | 1,147 ms | 9.3% |
| 4B | 1,918 ms | 1,618 ms | 1,627 ms | 15.6% |
| 35B | 2,441 ms | 1,940 ms | 1,970 ms | 20.5% |

## 评测方法

2026-12-18 在 Apple M4 Max、64 GB 上执行。三个仓库独立索引，每题只搜目标仓库。两边使用同一公开提交中小于等于 1 MiB、有效 UTF-8 的 Rust、Python、JS、TS 系列源码。用 `git archive` 导出普通文件，在临时目录建立 Git 索引，不读取工作树、会话或本地记忆。文档、评测答案及 Git 历史不进入检索。

| 仓库 | 文件 | 符号 | 片段 | 用途 |
|---|---:|---:|---:|---|
| [Memora 28c6552](https://github.com/phodal/memora/tree/28c65525a1a5b6b5b3aa36e4d41d48457d60a171) | 51 | 602 | 968 | [32 题开发集](../blind/cases.tsv)、[32 道旧题](../rerank/cases.tsv)、[16 道补充题](../rerank/specific.tsv) |
| [Entrix 17a3c1d](https://github.com/phodal/entrix/tree/17a3c1dd0643696a26cbe036db51b57f680e6151) | 58 | 630 | 936 | [20 道新题](entrix.tsv) |
| [Pero bab5d83](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) | 3,307 | 40,675 | 58,663 | [20 道新题](pero.tsv) |

- 初排使用词项、Qwen3-Embedding-0.6B-Q8_0 和调用关系扩展。重排只让聊天模型从前 8 个符号中挑一个提到首位，其他顺序不动。所有模型都用[同一提示和候选格式](../../crates/context/src/code/rank.rs)。全量模式为 `--rerank`，按需为 `--rerank=auto`，默认关闭。
- 在 Memora 前 32 题回放之前的选项，检查 0 至 0.05 的余弦分差。选择 0.03，并保留同名实现的模型比较。首位需领先池中其他有分候选的最高分至少 0.03，且至少有一个可比较分数。缺少向量时继续调用模型。两种模式共用精确命中、敏感内容和候选不足时的跳过条件。
- [生成脚本](generate.py)按路径、符号和行号的 SHA-256 抽取 20 个不同文件中的函数，每个函数 12 至 90 行。以函数源码为输入，本机 Llama 3.1 8B 生成中英文各 10 题。题集和排序代码均在对照结果揭晓前冻结。计分使用原题，不挑题或手工更换答案。生成问题可能包含标识符、缺少上下文或存在多个合理实现。单一目标文件只能衡量定位指定来源的能力。
- 取 Memora 前 12 个主命中，Augment 取 MCP `codebase-retrieval` 按原顺序返回的 `Path:`，均按文件去重取前 5。不把关联边另算命中。Top 1、3、5 计题数，MRR@5 对前五以外记零。Memora 另记路径、短符号名和起始行完全匹配的符号排名。逐题数据中 0 代表未命中。
- Auggie 1.3.0-prerelease.202612140912，使用 `--wait-for-indexing` 和无关的仓库布局预热问题，等到明确的 `Workspace indexing complete` 才开始计分。已丢弃上传超时提示出现时的首次 Pero 尝试。仅对公开源码运行外部服务。Memora 逐题运行 release CLI，检查语义检索在线、无历史、无意外回退。两者计时均不含建索引和启动模型，Auggie 使用常驻 MCP 进程。
- 聊天服务使用 llama.cpp b12973，禁用推理输出和提示缓存。旧题和 Entrix 主评测计时期间后台仍在为 Pero 建向量，绝对延迟受 GPU 竞争影响。Pero 在建完索引后单独测量。调用次数指实际选出候选的聊天请求，不含查询向量。每种配置只跑一轮主评测，耗时受硬件、后台负载和服务波动影响。

## 复算与重跑

```sh
python3 eval/cost/report.py | diff -u eval/cost/summary.tsv -
shasum -a 256 crates/context/src/code.rs crates/context/src/code/rank.rs src/main.rs | shasum -a 256
shasum -a 256 eval/cost/entrix.tsv eval/cost/pero.tsv
```

冻结值依次为 `ea27a06b4b40d34f4dc60df00310c03d1c36a627d227b506c6c222145e3b7d24`、`9a10756fac8f3f31fc93bb41ecbb98e2b5ffeef9395262c448e628e17c7f0c0f`、`e608f1f1c114f083540b275b0dd4366bc13c6850a9ed38392ae740d502413ade`。

重跑需要本机有上述公开提交。先构建 release 并在单独终端启动向量服务，模型文件放在仓库外。以下使用 Bash 和 Python 3.11 以上。

```sh
cargo build --release --locked
llama-server --offline --no-ui --host 127.0.0.1 --port 19385 \
  --alias Qwen3-Embedding-0.6B-Q8_0 -m "$EMBED_GGUF" --embedding --pooling last \
  --ctx-size 8192 --batch-size 8192 --ubatch-size 8192 --parallel 1
```

```sh
set -eu
work=$(mktemp -d)
run() { python3 eval/cost/bench.py "$@" --work "$work"; }
run memora index --source .
run entrix index --source "$ENTRIX"
run pero index --source "$PERO"
for repo in memora entrix pero; do
  run "$repo" base > "$work/$repo-base.tsv"
done
```

另开终端分别启动 Qwen3-1.7B Q8_0、Qwen3-4B Q4_K_M 和 Qwen4-35B-A3B UD-Q4_K_M，每次只运行一个聊天模型。将 `CHAT_GGUF` 和 `ALIAS` 设为对应文件及模型名。

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 19386 \
  --alias "$ALIAS" -m "$CHAT_GGUF" --ctx-size 16384 --parallel 1 \
  --cache-ram 0 --no-cache-prompt --reasoning off --n-gpu-layers 99
```

在保留 `work` 的终端中，按启动的模型分别设定 `label` 为 `1.7B`、`4B`、`35B` 后执行下列循环。所有模式使用同一份向量索引。请勿对同一库并发改写端口。

```sh
for repo in memora entrix pero; do
  for mode in always auto; do
    run "$repo" "$mode" --chat 19386 --label "$label" > "$work/$repo-$label-$mode.tsv"
  done
done
```

最后两次检索会将固定的公开源码快照发给已登录的 Auggie 服务。`--collect` 校验路径并替换本目录逐题结果，单独运行 `report.py` 只读已有数据。

```sh
run entrix augment --source "$ENTRIX" > "$work/entrix-ready.tsv"
run pero augment --source "$PERO" > "$work/pero-ready.tsv"
python3 eval/cost/report.py --collect "$work" > "$work/summary.tsv"
cp "$work/summary.tsv" eval/cost/summary.tsv
```

要单独核对 35B 时延，等所有索引就绪后在独占端口新启同一 35B 服务，把服务端标准输出和标准错误重定向到 `$work/isolated/server.log`。事先用 `mkdir -p "$work/isolated"` 创建目录。服务的请求顺序须与下列命令一致。脚本检查两轮的逐题结果与主评测一致，检查日志中的请求总数和每次请求的输入 token 数。

```sh
for mode in auto always; do
  run memora "$mode" --chat "$PORT" --label 35B > "$work/isolated/memora-35B-$mode.tsv"
done
python3 eval/cost/timing.py "$work/isolated" > "$work/timing.tsv"
```
