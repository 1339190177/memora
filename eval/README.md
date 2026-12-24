# Memora 与 Augment 的代码定位实测

[记忆适用性回归](memory-applicability/README.md)覆盖默认召回扣留过期代码建议、注释或无关改动不误伤、无锚点记忆标为 unchecked、无关查询拒答、撤回后复扫不复活，以及同分按 ID 稳定排序。

[Memora 与 Graphify 的插件对照](plugins/v0.2.0.md)记录 Cursor Agent 在七个仓库上的逐题结果、Skill 与指南读取、MCP 返回和用量。另见[复跑步骤和历史基线](plugins/README.md)。

[Kedro 迁移和相似断言消歧](evidence/budget/assertions/trace/kedro.md)对比真实 Auggie MCP，记录三轮严格引用、双语回归和剩余失分。

[PyTCTracer 测试到生产方法复测](evidence/budget/assertions/trace/README.md)覆盖 Arrow 和 Chartify 共 40 题，保留首次迁移成绩及后续调优结果。附真实 Auggie MCP、350 次单轮作答和旧双语题三轮回归。

[跨语言严格引用复测](evidence/budget/assertions/multilang/holdout-README.md)覆盖 6 道双语新题。三轮严格通过共计 4K Memora 23/36、Auggie 29/36，8K 分别为 20/36 和 29/36。

[Go、Python 与 TypeScript 独立复测](evidence/budget/assertions/multilang/README.md)覆盖 chi、Flask、ky。4K 证据收齐为 main 10/24、#162 早期版本 6/24、真实 Auggie MCP 21/24。附 144 次单轮作答和四项检索消融。

[三仓库测试断言与实现复测](evidence/budget/assertions/cross/README.md)对照真实 Auggie MCP。调优集 4K 收齐由 7/16 到 16/16，独立 walkdir 留出集保持 4/8。附 144 次模型作答和 1,296 次历史检索回归。

[连续源码与引用复测](evidence/budget/assertions/CONTINUITY.md)在 #162 上保留测试设置、断言和短实现。4K 证据收齐从 20/30 到 23/30，严格通过从 4/30 到 8/30。附两档预算、逐题回退及离线复核。

[Rust 断言与生产实现配对](evidence/budget/assertions/README.md)对照 #161 和真实 Auggie MCP。8K 收齐从 16/30 提升到 26/30，严格通过从 8/30 降到 7/30。附 360 次作答、消融和 globset 新题。

[Rust 语法标注与局部变量来源](evidence/budget/presentation/AST.md)复测 384 次。两者一起使用时，4K 严格通过从 12/60 到 15/60，8K 从 14/60 到 13/60。

[固定源码后的引用实验](evidence/budget/presentation/README.md)对比路径行号、角色、证据 ID 和同名分组。448 次作答显示，角色加 ID 减少了无效坐标，严格通过率未稳定提升。

[跨文件配对、测试断言与逐项引用](evidence/budget/pairing/README.md)以 #154 合并版为基线。Rust 4K 收齐数从 66/150 到 104/150，另附 768 次 Agent 作答和三组跨语言回归。

[预算感知源码和 Agent 复测](evidence/budget/README.md)对照主线 6ca8767 和真实 Auggie MCP。调优版在 Rust 题上 4K、8K 首查收齐 66/150、88/150，Auggie 为 65/150、96/150。附三组回归、消融、逐题数据与离线复核。

[第二轮优化与新盲测](evidence/optimized/round2/README.md)在主线 `7c77816` 上复测。新题 4K 首查收齐 12/24，严格通过 12/24。跨文件仅通过 3/12，附逐题失分原因。

[索引与片段优化复测](evidence/optimized/README.md)包含原题回归和 12 道新增双语题。新题 4K 原生证据收齐次数为主线 10/24、优化版 18/24、Auggie 15/24。

[Memora 与 Auggie Context Engine 对比方案](../docs/auggie-context-engine-comparison.md)整理五层评测和四批历史数据。[首轮源码证据与 Agent 盲测](evidence/README.md)用三个公开仓库的 60 道新题，比较 2K、4K、8K 预算下的关键行覆盖、回答与引用。[本轮问题清单](evidence/issues.md)按索引、检索和 Agent 行为列出受影响题号与验收建议，附[逐题对照](evidence/issues.tsv)。

[Stencila](../docs/code-search-stencila.md) 和 [Kimi CLI](../docs/code-search-kimi.md) 两轮独立原型实验考察日志、符号与正文证据的排序取舍。

[Pero 默认索引实测](indexing/README.md)记录冷启动、CPU 与 GPU 对照、跨工作树复用、忽略规则和按需正文的召回率。另保留[旧工作台的全量结果](indexing/legacy.md)。

[模块召回与第三轮跨仓库盲测](modules/README.md)复查 Pero 的 11 道漏题，对比默认检索、模块检索、关闭查询反馈及 Augment。

[多路召回与第二轮跨仓库盲测](recall/README.md)复查 9 道漏题，对比新旧初排、关闭图扩展、按需重排和 Augment。

[按需重排序与跨仓库盲测](cost/README.md)比较三种本机模型，并在 Pero 和 Entrix 的公开快照上对照 Augment。

[首位排序与重排延迟](first/README.md) 沿用 16 条路径检查实际实现是否排在第一，另用 32 道新盲题对比原排序、新排序、两种重排和真实 Auggie。

[Graph P1 评测](p1/README.md) 单独衡量 HTTP / Command 关联和 Rust 类型推断对 16 条路径的收益，另用 32 道全新盲题对比本机重排与真实 Auggie。

[Graph P0 评测](graph/README.md) 对比关图、旧图、新图、本机重排序和 Auggie MCP，并列出 32 道新题的逐题得失。

[候选重排序评测](rerank/README.md)包含第二轮 32 道盲测、16 道补充题和前一轮的回归结果。

第一轮[纯代码盲测](blind/README.md)使用同一公开提交、全新 32 道题和仅含源码的归档。

后续的[分块和调用关系复测](chunks/README.md)沿用本页的快照、题集和指标。下文保留初版符号索引的结果。

2026-12-18 在同一份 [Memora 公开快照](https://github.com/phodal/memora/tree/28c65525a1a5b6b5b3aa36e4d41d48457d60a171) 上运行。选择拆分 crate 之前的共同提交，确保历史评审中提到的代码仍在原位置。没有把本轮实现、评测题、答案或会话放进被索引的仓库。

**在这 24 个任务中，按源码类型对齐后，Augment 有 19 次把目标文件排第一，Memora 加入历史后有 16 次。** 两者前 3 个文件各命中 22 次。历史对已有评审指出具体位置的问题帮助最大。

| 方法 | 文件 Top 1 | Top 3 | Top 5 | MRR@5 | 中位耗时 |
|---|---:|---:|---:|---:|---:|
| Memora 词项 + 符号 | 11 | 16 | 17 | 0.550 | 20 ms |
| Memora 加本机向量 | 14 | 21 | 22 | 0.719 | 41 ms |
| Memora 再加本机历史 | 16 | 22 | 23 | 0.781 | 58 ms |
| Auggie 原始文件顺序 | 18 | 21 | 23 | 0.824 | 2,002 ms |
| Auggie 仅保留相同源码类型 | 19 | 22 | 24 | 0.859 | 同一批响应 |

## 测量方法和局限

- [开发题 16 道](memora.tsv) 取自真实仓库实现、过往评审问题和开发任务。问题用中英文重新表述，提前指定一个主要实现文件和符号。试跑后调整了历史引用附近的匹配方式，又用[另外 8 道题](holdout.tsv)检查泛化。没有在这 8 道题上调整排序。所有题都有答案，没有测试无答案时的误报率。
- Memora 使用相同快照的 51 个源码文件、602 个符号。FTS5 和符号检索可离线运行。向量使用本机 llama.cpp 和 Qwen3-Embedding-0.6B-Q8_0，索引每个定义的前 1,100 个字符。没有使用大模型回答问题或改写查询。
- Auggie 版本为 1.3.0-prerelease.202612140912，提交 70db6a35。GitHub 搜索服务未收录此仓库，改用已登录的 Auggie CLI 对公开归档建索引，逐题调用真实 MCP 工具 `codebase-retrieval`。两组分别启动进程。只传查询，不传答案、用户会话或本地工作树。过滤版从同一批响应去除文档、配置等非支持类型后再取前五，索引本身没有改变。
- 每题取 Memora 的前 12 个符号或 Auggie 返回的全部片段，按首次出现对主结果文件去重。调用方、历史里的路径不计入排名。MRR@5 将目标文件在前五中的排名取倒数后求均值，未命中记零。额外统计 Memora 严格匹配文件和符号名的 Top 1 / 3 / 5，依次为词项 7 / 12 / 13、混合 9 / 15 / 16、混合加历史 12 / 18 / 19。Auggie 返回源代码片段，未把片段覆盖等同于符号命中。
- 耗时为每题一次端到端取数的中位数。Memora 使用本地 debug CLI，包含进程启动。Auggie 计已初始化 MCP 的工具往返，包含网络和服务等待。两者返回长度、运行位置和缓存不同，未统一 token 预算，耗时只描述本次环境。
- 原始排序摘要见 [Memora 逐题排名](results.tsv) 和 [Auggie 逐题排名](auggie.tsv)。`file_rank5` 的 0 表示前五未找到，`symbol_rank12` 的 0 表示前十二未找到，`links5` 统计前五个符号里有历史位置引用的数量。没有保存用户消息、模型权重或第三方原始响应。

## 历史贡献与失败案例

| 题组 | Memora 词项 Top 1 / 5 | 加向量 | 再加历史 | Auggie 原始 | Auggie 仅源码 |
|---|---:|---:|---:|---:|---:|
| 开发 16 题 | 8 / 13 | 10 / 14 | 12 / 15 | 12 / 16 | 13 / 16 |
| 保留 8 题 | 3 / 4 | 4 / 8 | 4 / 8 | 6 / 7 | 6 / 8 |

本地只使用项目目录严格匹配的两次过往 Codex 会话，共 12 条用户与助手消息，排除了当前会话。只替换了临时工作区的 cwd 元数据。第 1 至 3 题来自同一份历史评审，问法与证据相关，不能当作独立盲测。Augment 没有看到这些消息，比较纯代码检索时应看 Memora 加向量这一行。

- 第 1 题问桌面端跨页提炼。纯代码先命中浏览器的选择逻辑，目标文件未进前五。历史引用将 `desktop/src/studio/inbox.rs:129` 指向 `Studio::inbox`，目标文件和符号均升至第一。
- 第 2 题切换项目，文件本来就在第一，但加入历史才将 `Studio::open_project` 从第 7 个符号提到第一。第 3 题时间线定位从第二个文件升至第一。
- 第 7 题 Codex 会话切换工作目录，Memora 错把桌面端打开项目的逻辑排在前面，未找到 `src/collect.rs`。Augment 原始第 5、仅源码第 3。第 6 题虽然找对了同步文件，未把真正调度任务的 `tick` 放进前 12 个符号。
- 第 22 题模型引用越界检查，Memora 的目标文件在第 3。Auggie 原始第 7，去除非源码后第 5。历史对保留题的整体文件指标没有改善。
- 另以 6 个关于原评审、审批与跨会话验证的问题检查本机 `sessions`。预期的具体消息有 2 次排第一、6 次都在前二，前 3 题的目标是同一条详细评审。样本很小，只有 4 条不同的目标消息。未向第三方发送这些问题或会话，也未对 Auggie 的私有会话检索打分。

## 复现

在仓库根目录运行。需要本地 Git 包含上述快照。默认只用临时目录和本地检索。向量实验需先启动兼容的本地服务。复测个人会话时，按时间顺序重复传入 `--session` 指定本项目旧 Codex JSONL 文件。原始会话不随仓库分发，其他会话的结果会不同。

```sh
cargo build --locked
python3 eval/compare.py
python3 eval/compare.py --embedding-port 18885
```

以下命令另行调用已登录的 Auggie，把固定的公开快照交给 Augment 建索引。脚本拒绝同时传入本地会话或模型参数。输出为 TSV，摘要写入标准错误。

```sh
python3 eval/compare.py --auggie
```
