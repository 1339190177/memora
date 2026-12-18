# Pero 中英文代码重排实测

本页数字来自合入新版调用图之前的 fe386e2，复现原始基线请使用该提交。

新版调用图上的[双路检索与按需 Jev 评测](routing.md)单独记录，包含 CLI 冷启动和第二轮候选的代价。

在 M4 Max 上用同一个 [Pero 公开提交](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 对比初排、Laya Code R2、带调用图扩展的 R2 和 Jev。**建议维持本地混合检索默认值。** R2 加剧了首位误排，Jev 在已召回的符号中更善于选出目标，但需要额外网络请求和代码外发。

[完整汇总](summary.tsv) · [本地正序](results.tsv) · [本地逆序](repeat.tsv) · [Jev 逐题记录](jev.tsv) · [本地运行方法](../../tools/laya/README.md)

## 原始 100 题

| 方案 | 文件 Top 1 / 5 | 符号 Top 1 / 12 | 符号 MRR@12 | 符号升到首位 / 失去首位 | P50 / P95 毫秒 |
|---|---|---|---:|---|---|
| 初排 | 50 / 66 | 38 / 67 | 0.464 | — | 173 / 264 |
| Laya Code R2 | 45 / 66 | 34 / 67 | 0.445 | 2 / 6 | 318 / 475 |
| R2 + GAR | 45 / 65 | 34 / 64 | 0.443 | 2 / 6 | 396 / 611 |
| Jev Choice 直接提到首位 | 55 / 67 | 47 / 67 | 0.534 | 17 / 8 | 524 / 803 |
| Jev Noul 概率融合 | 54 / 69 | 48 / 67 | 0.550 | 13 / 3 | 524 / 803 |
| Jev Choice 置信度 ≥ 0.75，事后回放 | 56 / 67 | 46 / 67 | 0.522 | 11 / 3 | 同一响应 |

- 初排已启用常规调用和反向导入扩展。额外的 GAR 在 93 题上实际打分了新邻居，没有增加首位命中，另有 3 个目标被挤出前 12。这里测试的是基于调用图的一轮有限扩展，不能外推到其他图或多轮策略。
- 原始中文 50 题的符号首位从 16 变为 R2 的 13、Jev Choice 的 19、Jev 融合的 19。英文 50 题从 22 变为 21、28、29。原题目标不同，需要结合下方配对结果解释。
- 单看原始 [40 道留出题](../indexing/pero.tsv)，初排、R2、GAR、Jev Choice、Jev 融合的符号首位分别为 18、15、15、20、20，文件首位分别为 24、21、21、23、22。Jev 的符号提升没有在这组题上转化为文件首位提升。
- 例如第 15 题询问 Windows UIA 会话状态，初排目标在第 10，R2 排到第 12，GAR 将它挤出窗口，Jev Choice 提到首位，融合排第 2。第 1 题询问 Artifact 的 SHA-256 校验，初排正确，四种重排都降到第 2，Jev Choice 给出的置信度仍有 0.91。

## 40 个相同目标，分别用中英文查找

将每道留出题译成另一种语言，保留原有标识符、条件和目标，形成 40 对、80 次查询。[翻译](paired.txt)行号与原题编号一致。每种语言各有 20 道原题和 20 道译题，这一组与上表重叠，不能合并为独立新题。

| 方案 | 中文符号 Top 1 / 12 | 英文符号 Top 1 / 12 | 中文 P50 / P95 毫秒 | 英文 P50 / P95 毫秒 |
|---|---|---|---|---|
| 初排 | 10 / 25 | 19 / 32 | 168 / 273 | 168 / 279 |
| R2 | 7 / 25 | 16 / 32 | 317 / 434 | 305 / 442 |
| R2 + GAR | 7 / 24 | 16 / 31 | 394 / 565 | 379 / 627 |
| Jev Choice | 16 / 25 | 23 / 32 | 521 / 589 | 524 / 803 |
| Jev Noul 融合 | 14 / 25 | 24 / 32 | 521 / 589 | 524 / 803 |

初排有 24 个目标两种语言都进前 12，8 个仅英文进，1 个仅中文进，7 个都没进。固定窗口内的重排无法补回缺失候选。第 29 题的 Web 标签授权逻辑在英文初排就是首位，中文未进前 12。优先评估中英文双路召回，再对合并的候选按需重排。两种语言分别执行完整检索，数据包含初排和翻译措辞的影响，不能单独归因于决策模型。

## 评测口径

- 60 道开发题来自 [cost](../cost/pero.tsv)、[recall](../recall/pero.tsv)、[modules](../modules/pero.tsv)，另有原 40 道留出题。单仓库合成定位题，未做人类多答案标注。沿用原问题和行号，没有重新选题。
- 新建隔离工作树和索引，Qwen3-Embedding-0.6B Q8_0，40,675 个符号、3,340 个模块摘要，正文向量为零。关闭后台填充，避免查询顺序改变索引。每次取 12 个符号，文件按首次出现去重，符号要求路径、短名和定义行都一致，未命中记 0。没有启用 Web 的翻译扩展、聊天记录或聊天模型。
- Release CLI 加常驻模型。每题轮换三种本地模式，第二轮反向遍历。两轮共 840 次计分请求，逐题核对文件和符号排名、步骤及扩展数一致，未发生推理失败。质量每题只计一次，耗时合并两轮，含进程启动、Git 校验、搜索、推理和结果读取。P95 用最近秩。机器另有索引与构建负载，两轮 GAR 的原题 P50 分别为 372 和 491 ms。计时用于观察量级，非独占硬件基准。
- 本地策略移植自 Worker 91939c4 的有限步骤、快照校验和无进展退出机制。[决策代码](../../crates/decision/src/lib.rs)与[驱动](../../crates/context/src/code/decision.rs)独立于设备协议。R2 使用 Metal FP16 和 128 个状态 token。图扩展参照 [GAR](https://github.com/terrierteam/pyterrier_adaptive) 的思想，使用已核验的调用边。
- Jev 每题一次 HTTPS 请求，向 TypeSafe 发送公开源码的相对路径、片段行号、每条最多 512 字符及问题。一个共享状态内同时请求 1 个 Choice 和 12 个 Noul。两种策略共用一次端到端计时，包含网络，不能视作两次独立跑分。原 100 题仅 API 的 P50 / P95 为 367 / 627 ms。140 次请求均返回 jev-1.14.0，输入共 335,462 tokens，另有一次合成连通性测试。R2 与 Jev 的上下文、截断和输入格式不同。
- Choice 将一个候选提到首位，Noul 与初排名次等权融合。另用 Choice 的 confidence ≥ 0.75 事后回放，阈值参考 Worker 的目标选择，未复现其完整判定条件。该行不节省已发出的请求。Jev 仅用于这次评测，未接入日常搜索。

## 复现

先按[本地模型说明](../../tools/laya/README.md)构建并启动 R2。下方命令在仓库根目录运行，准备阶段需要 18885 端口空闲，PERO、SERVER、MODEL 分别指向本机 Pero 仓库、llama-server 和 Qwen3 Embedding 的 GGUF 文件。临时库含源码，不要上传。

```sh
RUN="$(mktemp -d)"
python3 eval/decision/prepare.py --binary target/release/memora --source "$PERO" --server "$SERVER" --model "$MODEL" "$RUN/fixture"
"$SERVER" --offline --no-ui --host 127.0.0.1 --port 19885 -m "$MODEL" --embedding --pooling last -c 8192 -b 8192 -ub 8192 --alias Qwen3-Embedding-0.6B-Q8_0 -np 32 --kv-unified --kv-unified-per-slot 8192 -ngl 99 &
EMBED_PID=$!
# 等待 llama-server 就绪
python3 eval/decision/bench.py --fixture "$RUN/fixture" "$RUN/results.tsv"
python3 eval/decision/bench.py --fixture "$RUN/fixture" --reverse "$RUN/repeat.tsv"
# 可选的外部 API 评测，会将上述公开片段发送给 TypeSafe 并产生用量，密钥读取根目录 .env 的 TYPESAFE_API_KEY，未配置时在终端隐藏输入
python3 eval/decision/jev.py --fixture "$RUN/fixture" "$RUN/jev.tsv"
kill "$EMBED_PID"
```

运行 `python3 eval/decision/report.py` 从随附的三份逐题记录重新生成汇总，无需网络或模型。
