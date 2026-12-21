# 如何复核双语源码证据评测

## 冻结与隔离

本轮于 2026-12-20 UTC 运行。在正式检索前，从以下公开发布版本的实现和测试直接编写 [60 道新题](cases.tsv)，每仓 20 道。未用 Memora 生成候选或改写题面。两种语言描述相同事实。题库含 20 道单文件行为题（S）、20 道跨文件题（X）、10 道实现与测试题（T）、10 道仓库未提供相应内置功能的题（N）。N 题用于测量在缺证据时能否拒答，无法代表所有开放性问题。

| 仓库 | 提交 | 主语言 | 有答案的原题 / 问法 | 索引向量数 |
|---|---|---|---:|---:|
| [Requests v2.32.5](https://github.com/psf/requests/tree/b25c87d7cb8d6a18a37fa12442b5f883f9e41741) | `b25c87d` | Python | 17 / 34 | 1,089 |
| [Cobra v1.9.1](https://github.com/spf13/cobra/tree/40b5bc1437a564fc795d388b23835e84f54cd1d1) | `40b5bc1` | Go | 17 / 34 | 1,013 |
| [Express 4.21.2](https://github.com/expressjs/express/tree/1faf228935aa0a13111f92c28ee795be64ce3f0f) | `1faf228` | JavaScript | 16 / 32 | 277 |

题面、两个答案和两条证据的 SHA-256 为 `25a6284bacd10b03b97161b8b0e88a1070a910d1bebbef005b0bf52be141b9b6`。运行前锁定文件，评分脚本随后编写。每个请求只传当前问法。题库、数据库、原始响应、日志都在索引树外。每组用同一提交的干净副本。Memora 使用空的独立 home，未导入会话。Auggie 只接触公开项目和查询。Qoder CLI 在独立空目录运行，只接收任务和公开片段。问题对检索系统及回答模型隐藏答案，出题人看过源码。公开项目可能出现在模型训练集。

## 第三层如何计分

- 在 Apple M5 Pro、48 GiB 上构建 [Memora main a2a8bc5](https://github.com/phodal/memora/commit/a2a8bc580b24bce26ca4c8a4976e08970a36833b) 的 release 程序。使用本机 Qwen3-Embedding-0.6B-Q8_0、`code-index --embed` 和 `mcp --code`。每题新建连接，`code.search` 只传 query，默认 limit 为 8。检查语义检索已生效，无离线、过期或纯字面降级。未使用工作台的独立翻译或重排流程。
- 官方 Auggie 1.3.1（`35743e98`）每仓一个常驻 stdio MCP。通过 [eval/compare.py](../compare.py) 预热仓库布局问题，等到工作区索引完成，再逐题调用真实 `codebase-retrieval`。首次上传曾提示超过 30 秒，计分从完成信号之后开始。两端都按题号顺序，奇数题先中文，偶数题先英文。
- 每端 120 次正式检索，各一次。延迟只计工具往返，包含 Auggie 网络时间，排除建库、进程启动和初始化。P50 取中位数，P95 取第 114 个有序值。连接生命周期、服务端缓存、输出大小不同，且有并发任务。未测三轮稳定延迟或费用等价性。
- 用相同 Qwen4 词表和正则对工具文本截取 2,048、4,096、8,192 token。该口径给两边同样的证据额度，和 DeepSeek 服务实际计费 token 有区别。原生口径保留 MCP 的文本内容，包括 JSON 元数据、缩进和重复片段，去掉协议外壳。另将 Memora 的 `snippet` 与 `snippet_start` 和 Auggie 的编号片段按原顺序转成同一种路径加行号格式，保留重复，按完整行截断。没有从本地源码补全返回内容。
- 每题两处锚点分别对应 `a/x` 和 `b/y`。路径、行号和去掉首尾空白的源码行均匹配才算找到。原生 JSON 截断时从完整响应恢复定位信息，仅计截断前已完整展示的源码行。两个标记依次为 `00`、`01`、`10` 或 `11`，完整命中要求 `11`。N 题写 `-`。文件名次按有源码的路径首次出现去重，0 表示未返回。严格判据可能漏掉其他等价实现、注释和测试。

## 第四层如何计分

[受限 Agent](agent.py) 使用 Qoder CLI 1.1.81 的 `DeepSeek-Flash`，关闭思考、会话持久化和内置工具。宿主解析 JSON 动作并提供相同的受限搜索与读取。每一轮都重新发送题面和已有证据，不提供引擎身份、参考路径或标准答案。每种预算每组独立运行，模型服务没有固定种子。四千档为主分析。

| 组别 | 前半段额度 | 后半段额度 |
|---|---|---|
| Baseline | 模型选择 1–2 个 grep/read，或直接作答 | 按需再请求 1–2 个 grep/read |
| Memora | 回放真实 Memora 首次查询的统一格式源码 | 同上 |
| Auggie | 回放真实 Auggie 首次查询的统一格式源码 | 同上 |

grep 在各仓主语言的 Git 跟踪文件中做不区分大小写的字面搜索，含测试，展示匹配前后各三行。read 按相对路径和行号读取前后各 35 行。一次申请两个动作就平分本段额度，未用额度不结转。预算只限制累计返回的证据，重复发送的提示和输出另计。三组对比的是首轮检索给同一受限 Agent 带来的作用。未测宿主自主选择 MCP、连续改写 MCP 查询、Memora 的其他导航工具或任意 shell。

- 有答案的问法要求按顺序答对两个值，比较时忽略大小写、外层引号和末尾空括号。提示要求标识符用裸名。两处引用均须精确列出预定的 `文件:行号`，且实际片段里有完整锚点。额外引用不加减分。严格通过要求答案和引用同时通过。单独列出答案正确数、两条引用都命中的题数，后者不衡量所有附加引用的准确性。
- 缺证据的问法要求显式返回 `unknown` 且不给答案。分别报告拒答和有答案题上的错误弃答。每个检索、grep、read 计一次工具调用，回放也计一次。Agent 的 `ms` 只计回放和模型循环，真实 MCP 时间见检索表。Qoder 的 `credits` 来自 CLI 回执，不能换算成两套系统的总成本。CLI 未提供可用的模型输入输出 token 数。
- 50 道正例独立抽样，中英文成对保留。固定种子 20261220，配对 bootstrap 重采样 10,000 次。表中两组差值为 Memora 减 Auggie，区间取第 250、9,750 个有序值。只反映这批题的波动，未覆盖其他仓库、模型、版本或重复调用产生的方差。
- 看过默认检索结果后，另跑 Memora `limit=50` 的全量检索及 4K Agent 诊断。单独保存，后续须另取新题验证。

## 主线更新后的复核

在 `3eabb30e12b291503dbbda326bbfcac7de081942` 重新构建 release，复制隔离数据库并执行 `code-index --embed`，三个项目复用 58、59、170 个索引文件，更新数均为 0。用新进程重放两套 Memora 检索，排除计时字段后比对原始文本。按 [cases()](retrieve.py) 顺序把每份文本编码为 UTF-8，末尾加一个 NUL 字节，再串联求 SHA-256。两次的摘要分别一致。

| 配置 | 两个提交共同的响应摘要 |
|---|---|
| 默认 | `6c63eb15401b5ffd5cdee1b61a3eb7f68b7603c279d584e0673afc1da0187e58` |
| limit=50 | `35b45f8d95aa0e8dd97e1c3ab9dc0446b64f02452ba4b433058e288edb50da56` |

## 复算与复跑

复核已发布的 TSV 仅需 Python 3.12 或以上，在 Memora 仓库根目录运行 `python3 eval/evidence/report.py`。它检查题集摘要、配对、预算和通过条件，并计算统计区间。原始响应留在实验目录，不随仓库发布。逐行重新核对源码可见性需重新采集。

以下命令会请求外部服务并消耗账户额度。需先登录 Auggie 和 Qoder CLI，启动[本机向量服务](../../README.zh-CN.md#本机向量检索)，并让 [context.py](context.py) 能读取对应的 Qwen4 `tiktoken.model`。使用可写空目录，每轮使用不同目录。默认配置按当次版本编写。

```sh
set -eu
B="$PWD/eval/evidence"
D=$(mktemp -d)
git worktree add --detach "$D/main" a2a8bc580b24bce26ca4c8a4976e08970a36833b
cd "$D"
CARGO_TARGET_DIR="$D/build" cargo build --manifest-path main/Cargo.toml --release --locked --bin memora
python3 -m venv env
env/bin/python -m pip install tiktoken==0.14.0
env/bin/python "$B/prepare.py"
env/bin/python "$B/retrieve.py" memora
env/bin/python "$B/retrieve.py" auggie
for cap in 4096 2048 8192
do
  env/bin/python "$B/agent.py" --budget "$cap"
done
env/bin/python "$B/retrieve.py" wide
env/bin/python "$B/agent.py" --groups wide --budget 4096
env/bin/python "$B/score.py"
env/bin/python "$B/report.py" "$D"
```

[采集器](retrieve.py) 和 Agent 跳过已有记录。若有失败，保留日志并在原工作目录重试缺失项。汇总要求所有记录齐全。服务更新、缓存、模型采样和并发度会影响复跑结果。
