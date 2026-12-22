# Memora 0.1.1 和 Graphify 的 12 题配对测试

2026-12-21，Cursor Agent CLI，Composer 2.5。**Memora 在首次 MCP 调用和输入用量上领先，答案准确性没有超过 Graphify。** 两边都能查源码，Graphify 在 MCP 参数出错后通常能修正或靠直接读代码答对。Memora 的两处失分都来自同一回答中的前后矛盾。

[逐次计数](final.tsv) · [六道原题](cases.tsv) · [六道新题](blind.tsv) · [项目版本](projects.tsv) · [复跑方法与初测](README.md)

## 配对结果

| 指标 | Memora | Graphify |
| --- | ---: | ---: |
| 成功读到 Skill 正文 | 12/12 | 12/12 |
| 第一次 MCP 请求就返回候选记录 | 12/12 | 2/12 |
| 至少一次 MCP 返回候选记录 | 12/12 | 11/12 |
| 有候选记录的请求 / MCP 请求 | 22/22 | 12/27 |
| 三个事实均正确且无矛盾 | 10/12 | 12/12 |
| 原题严格得分 | 17/18 | 18/18 |
| 新题严格得分 | 17/18 | 18/18 |
| 全部严格得分 | 34/36 | 36/36 |
| 工具调用总次数 | 213 | 243 |
| inputTokens 合计 | 340,732 | 488,845 |
| cacheReadTokens 合计 | 2,542,336 | 4,005,888 |
| outputTokens 合计 | 38,114 | 38,562 |
| 单题墙钟时间中位数 | 56.36 秒 | 56.26 秒 |
| 各次墙钟时间之和 | 742.98 秒 | 756.90 秒 |

- 同一批六道原题，Memora 相比 0.1.0 初测，Skill 读取从 3/6 到 6/6，首次 MCP 有记录从 5/6 到 6/6，有记录的调用从 10/12 到 13/13。旧版六题耗时合计 384.90 秒，本次 413.05 秒。两次均为单轮，不能单独归因于某项改动。
- 本次 11 道题 Memora 输入更少，合计低 30.3%。原题为 190,009 对 284,583，外部题为 150,723 对 204,262，外部题低 26.2%。Click 的 env 反向多用 6,717。不同 token 计数分开报告，不折算费用。
- Memora 有 7 题更快，5 题更慢。外部题两边各快 3 题，耗时合计 329.93 对 333.93 秒。Memora 在 revision 快 13.02 秒，在 vector 慢 19.63 秒。总体中位数只差 0.10 秒，尚无稳定的速度优势。

## 如何判分

先固定题目和每题三个事实点，再在隔离工作树中运行 Agent。每题每组一次。新增题取自 Click、chi 和 p-queue 的真实实现及测试，涉及 Python、Go 和 TypeScript。模型只看到问题和统一的工具使用要求，未提供预期答案或评分表。检查了 24 份轨迹和外置结果，未发现读取本轮题库。这里的盲测指对答题 Agent 隐藏答案，题目由评测者选取并人工复核，未做独立双盲评审。

按原始答复逐点核对。**仅要求提到正确事实时，两边均为 36/36。** 复核时另加严格口径，同一回答先给出正确结论、随后又否定它，该点计零。两处扣分及原文位置列在下表。只评预设的事实，未把语言、长度和所有附加说明计入分数。例如两组各有四道英文题的主要说明用中文作答。满分也不保证每一处引用都正确。

| 题号 | 严格分 Memora / Graphify | 用时秒 Memora / Graphify | 复核依据与差异 |
| --- | ---: | ---: | --- |
| snapshot | 3 / 3 | 37.77 / 47.36 | 均答出无 summary 时 stdout 为空、新 minor 告警和新 major 拒绝，给出回归测试。见 `crates/code/src/compact/reader.rs:122–134,254` 和 `tests/snapshot_query.rs:22–104`。Memora 首次命中的函数范围延伸至 292，实际片段只到 196。 |
| setup | 3 / 3 | 45.13 / 48.95 | 均答出先锁再读和合并，先写 guide，再写 AGENTS.md 和 CLAUDE.md。见 `src/agent_guide.rs:319–337,356–377`。Memora 第二次请求带回 `tests/graph_agent_guide.rs:77–92` 的并发测试。 |
| risk | 3 / 3 | 92.56 / 105.27 | 均答出删除查 before、歧义使证据为 inferred 且置信度至多 0.8、得分 6 为 high。Memora 一次返回 `crates/code/src/diff.rs:497–511,525–571` 两段。Graphify 修正参数后找到了对应节点。 |
| vector | 3 / 3 | 80.15 / 60.52 | 均给出项目、路径、摘要及行号校验，任一写入失败整批回滚。见 `crates/code/src/vectors.rs:199–216,245–282` 和 `tests/code_indexing.rs:236–279`。Memora 首次命中 vectors.rs 的字段，关键写回事务需要回查。 |
| dispatch | 2 / 3 | 73.05 / 63.46 | 两组都说清授权、同连接发现、分开调用。Memora 在回答第 157 行把 pin 写为可选，末句第 161 行又说三者都必需。pin 只决定可见性，扣第 1 点。Graphify 一致。见 `src/mcp.rs:1003–1022,2749–2756,2798–2803`。 |
| revision | 3 / 3 | 84.39 / 97.41 | 均指出持久化 LSH 桶、证书计数、已满时返回 None 回退全量及重新打开测试。见 `crates/code/src/similarity/incremental.rs:113–114,417–446`、`crates/code/src/relations/clones.rs:92–102` 和 `crates/code/src/lib.rs:1088–1162`。两边的 Git 组合命令均被 Ask 拒绝，均披露依据 HEAD。另用 Memora CLI 验证两版有 10 个变更文件。 |
| Click · env | 2 / 3 | 55.38 / 62.53 | 均指出显式大小写和自动名转换。Memora 首次返回 `src/click/core.py:4101–4123`，答复第 25 行正确，但第 40 行把自动变量非空也写成走默认值，扣第 2 点。Graphify 正确。另见 `tests/test_options.py:917–962,1005–1017`。 |
| Click · scope | 3 / 3 | 48.27 / 45.43 | 两组都说明最外层退出才传递异常，退出栈决定抑制并被替换，Context 可复用。见 `src/click/core.py:575–581,723–727` 及 `tests/test_context.py:576–587`。Memora 初次片段没覆盖关键退出分支。 |
| chi · encoding | 3 / 3 | 57.33 / 51.99 | 两组都答出正权重按配置顺序选 compress，规范名 gzip 的零权重否决别名，改选 deflate。见 `middleware/compress.go:242–253,279–309` 和 `middleware/compress_test.go:237–238`。Graphify 两次 MCP 参数都错误，靠源码答对。 |
| chi · mount | 3 / 3 | 89.10 / 82.26 | 两组都指出自有处理器和挂载时继承的旧处理器，以及测试未覆盖父级替换。Memora 明说替换不会传播，Graphify 通过表格和 nil 条件说明。见 `mux.go:223–236,319–320` 和 `mux_test.go:435–499`。 |
| p-queue · clear | 3 / 3 | 40.84 / 49.95 | 均指出等待任务以 AbortError 拒绝，运行任务继续，先 empty 后 idle，清除本身不发 error。见 `source/index.ts:947–979` 及 `test/basic.ts:903–939,1030–1071`。 |
| p-queue · priority | 3 / 3 | 39.01 / 41.77 | 均区分 add 接受 Infinity 与 setter 抛 TypeError，变更后排到同级末尾，重复设值保留位置。见 `source/index.ts:837–852`、`source/priority-queue.ts:79–105`、`test/basic.ts:1766–1788`。Graphify 返回六个同名候选，Memora 返回两个实现及测试。 |

## 调用成功的边界

0.1.1 将三个工具的最小参数放在 Skill 开头，代码专用 MCP 的工具描述和参数错误也给出同一份示例。错误参数仍被拒绝。Cursor 用短路径独立副本，减少从个人缓存或错误仓库读 Skill 的情况。正式实验两组均用独立副本。

- Graphify 的 15 次失败中，11 次 `query_graph` 没有传入字符串 `question`，4 次 `get_section` 缺少可识别的节点名或 ID。这些应用错误通过 MCP 普通文本返回。其余请求为 10 次图遍历、1 次节点查询和 1 次消歧。消歧返回了具体文件和节点 ID，按候选记录计入。若只算确定的图结果，则首次命中为 1/12。
- Memora 的 dispatch 调用请求 20 条，Cursor 把 40,153 字节的返回移到外置文件。已核对原文件及 20 条命中，未观察到 Agent 再读取这个文件。若只计算直接内联可见的候选，Memora 为 21/22，首次为 11/12。revision 首次第一条结果与问题无关，vector 和 scope 也要补读。非空不能直接代表检索质量。
- 正式测试明确点名工具。另在 chi 上用启动脚本做探索，未点名的两次均未观察到读 Skill 或使用 MCP。明确点名的一次读了 Skill，并成功调用 context 和 def。另在临时副本的 `AGENTS.md` 写入下述偏好，再问两道同类问题，均读了 Skill 并拿到 MCP 候选。样本很小，提问措辞也有差异，不能换算成自动触发率。未修改正式对照的项目指令。

> For questions about repository behavior across files, use the memora-graph skill and its local MCP server first. Verify decisive lines in source and tests.

## 版本和独立验证

- 被测 Memora 源码固定为 `4710cbe`。运行工具用含本轮 MCP 修正的 release 构建，二进制 SHA-256 为 `824fb8692f7f577f3f386ac219a4984bd73774797da66fa848166437c9e5a481`，Skill 为 `0a86985666221cf643a895e78da449b889c4edb55e947b30cb6a6032a0c712bc`。题库、项目清单、Cursor 清单、MCP 配置、Skill 和二进制的冻结校验全部通过。四份暂存插件与仓库内版本一致。
- Graphify `2229fd5` 使用原版 Skill、本地 MCP 和预建 AST 图，无安装钩子。Cursor Agent `2026.12.15-99da7c2` 使用 Ask 模式和相同提示模板。每对同时运行，内外两组也有重叠。双方可用同版本工作树补读，未对比冷启动建图、文档语义图或其他模型。
- Skill Creator 验证通过。Plugin Eval 静态检查插件和 Skill 各为 100/100。隔离的 Codex 配置可安装该版本并列出代码专用 MCP。实际问答在 Cursor 上运行，未验证 Codex Desktop 调用。
- Memora 定向 Rust 测试 55 通过、16 忽略。真实 stdio MCP 测试通过，包含三种参数错误同连接重试、返回源码路径校验及工具范围检查。
- 在独立副本运行 Click 相关用例 8 个、chi 的嵌套路由和压缩测试、p-queue 的优先级及清空相关 Node 测试 32 个，均通过。补充实验确认 Click 显式变量空串会回退到非空自动值，chi 更换父处理器后两个子路由分别使用自有和旧父处理器，p-queue 重设相同优先级不改变 FIFO。Agent 会话自身没有运行这些测试。
