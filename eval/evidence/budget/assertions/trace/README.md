# 从 Python 断言追到生产方法

[新增 Kedro 迁移与双语复测](kedro.md)保留首次成绩、调整中的回退和三轮严格作答。

在 [PyTCTracer 函数级标注](https://github.com/jasonho2582001/comp0138-pytctracer/tree/9d8819156dca27c337aaba9572cb1a184f287887/experiment-data/ground-truths/function-level) 上派生 40 道英文题。每题给出完整测试名，要求返回第一条断言中被比较的标识符和被测方法名，依次引用断言行和生产方法的 def 行。**两组题均已参与调优**。这项实验衡量已知测试入口时的定位与引用能力，无法说明开放式代码问答或自动修复的整体胜负。

## 首查及单轮严格作答

每格依次为证据收齐、答案正确、严格通过。严格通过要求值、顺序、路径、行号全部正确且引用在页面中可见。逐项用 [audit.py](../../presentation/audit.py) 的 ordered 规则评分。分母为每个项目的题数。

| 项目 | 版本 | 4K | 8K |
| --- | --- | --- | --- |
| Arrow 25 | main | 9 / 18 / 8 | 10 / 19 / 7 |
| | PR 改前 | 10 / 16 / 9 | 12 / 19 / 11 |
| | 测试调用配对及最终版 | 25 / 23 / 23 | 25 / 24 / 24 |
| | Auggie | 11 / 17 / 10 | 18 / 20 / 17 |
| Chartify 15 | main | 5 / 7 / 5 | 5 / 8 / 5 |
| | PR 改前 | 6 / 9 / 5 | 7 / 9 / 6 |
| | 测试调用配对，首次迁移 | 8 / 12 / 8 | 8 / 8 / 6 |
| | 加隐式操作和同名候选，调优后 | 15 / 14 / 14 | 15 / 14 / 14 |
| | Auggie | 13 / 14 / 12 | 15 / 13 / 13 |

- Arrow 的同名测试分布在许多不同测试类中。按模块、类和函数名定位测试体，再读取该版本的调用记录。已解析调用优先，未解析时用接收者与类名作排序线索。许多语言环境测试共享同一生产方法，25 个样本并非 25 种不同实现。
- Chartify 首次迁移的 7 个缺口均在生产侧。相同方法名对应数值和日期坐标轴、不同绘图类，属性、下标与构造也不一定有显式方法调用。进一步改动保留至多两个同分候选的类和方法开头，为隐式操作补候选。这些推断不写入调用图。4K 的 c7 和 8K 的 c26 仍答错了断言标识符，两份回答都引用了正确的行。
- [原跨语言回归集](../multilang/holdout-README.md)的 12 个双语问法，改后两档均收齐 12/12，三轮严格通过从 23、20 提升到 30、26，历史 Auggie 为 29、29，分母 36。Flask 默认值与实际读取已同时出现。f6en 两档均三轮通过，f6zh 仍为 0/6，其中五次引用了另一个测试的普通 JSON 断言。另 24 个旧问法只复测检索，4K 保持 16/24，8K 从 18 降至 17，f3zh 缺少异常断言。没有调整旧评分规则。

## 数据来源与可复核范围

PyTCTracer 给出测试与生产函数的关系。我们自行选定 [Arrow 1.3.0](https://github.com/arrow-py/arrow/tree/87a1a774aad0505d9da18ad1d16f6e571f262503) 和 [Chartify 5.0.1](https://github.com/spotify/chartify/tree/cb401e019fb7625a0f301e572db385c13bf61c0f)。[派生脚本](derive.py) 从 40 和 32 条关系中保留单目标、两个方法均可定位且有 assert 的 25 和 15 条，使用 AST 生成行号。第一处 assert 只代表该测试的断言位置，函数级标注无法证明这条断言直接执行了目标方法。测试名、答案和坐标见 [Arrow](tasks.tsv) 和 [Chartify](chartify.tsv)，分别在 ad0e18a 和 f2d0765 冻结。未执行第三方测试套件。

main 初次采集基于 0381206，重建 d858282 后 80 页源码和坐标相同。current162 对应改前 1b95ca1 的检索代码，tracepy 对应 e626c59，合入主线后再采集 80 页相同。dispatch 对应 cf9245d。最终版本重新采集 Arrow 50 页和原跨语言 72 页，逐页路径、起始行、文本均与 tracepy 相同，复用相同输入的模型答案。Chartify 新增 30 次调优后作答。两份公开项目清单共 350 次单轮作答，原双语回归另追加 72 次。

Memora 分两档原生调用词法 code.context，校验完整 JSON 预算。Auggie 1.3.1 真实 MCP 完成索引后调用 codebase-retrieval，每题一份响应截到两档。所有组统一渲染，按 cl100k_base 截到完整行并核对源码。Qoder CLI DeepSeek-Flash 只看到问题、项目名和源码，关闭工具，没有补查。未做多轮 Agent 任务。模型生成有随机性，采集期间有并发编译，耗时仅供诊断。

## 复现

标准库脚本读取 [Arrow 记录](arrow.jsonl)、[Chartify 记录](chartify.jsonl)和[三轮回归记录](../multilang/tracepy-strict.jsonl)，检查条件覆盖并复算分数。提示摘要、源码与实际 token 数在采集时核对。

```sh
python3 -I eval/evidence/budget/assertions/trace/verify.py
python3 -I eval/evidence/budget/assertions/multilang/strict.py
```

在线重跑沿用[原实验环境](../README.md)。每个项目使用独立的空目录，避免同名引擎的结果文件覆盖。把 PyTCTracer 指定提交放在 tracer 下，两个干净的项目副本放在 sources 和 projects 下，子目录名为 arrow 或 chartify。T 为本目录绝对路径。按对应提交构建 release 二进制，复制到实验目录并按表中英文引擎名命名。以下示例会向外部检索和模型服务提交公开源码。

```sh
python3 "$T/derive.py" arrow | diff "$T/tasks.tsv" -
for engine in main current162 tracepy auggie; do
    python3 "$T/bench.py" fetch "$engine"
    python3 "$T/bench.py" answer "$engine"
done
```

Chartify 改用 derive.py chartify 和 chartify.tsv，两个 bench.py 命令均追加 --chartify，并增加 dispatch 引擎。复测原双语题时按旧文档采集 tracepy 后执行 repeat.py tracepy。
