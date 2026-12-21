# Kedro 迁移和双语断言回归

本轮比较同一 PR 的 d72b142（d72）、c6f7678（paired）、f2bb565（module）。paired 限制宽泛的生产侧提权，用数字输入区分相似测试，优先展示同一测试中写入和断言相同值的字段。module 额外区分模块级测试函数和测试类的方法。

## 新仓库的首次迁移

从 PyTCTracer 的 35 条 Kedro 标注中，按[派生规则](derive.py)保留单目标、能定位函数、首条断言能提取标识符的 6 道英文题。使用 [Kedro 0.19.8](https://github.com/kedro-org/kedro/tree/ba981350ad57dbcaabf5fd758a9a3d4399a91f20) 的 tests 和 kedro 目录，跳过模板。9341900 在检索前冻结了[题目与坐标](kedro.tsv)。仅 d72 的首次运行属于独立迁移，此后已用这个项目诊断和修复问题。没有执行第三方测试。

每格为 4K / 8K。严格通过要求两个值、顺序和可见的精确引用都正确。三个回合重复使用同一个检索页面，首次成绩计入总分。

| 版本 | 首查证据齐全 / 6 | 首轮严格 / 6 | 三轮严格 / 18 |
| --- | --- | --- | --- |
| d72 | 6 / 6 | 5 / 5 | 未追加 |
| paired | 5 / 5 | 4 / 3 | 未追加 |
| module | 6 / 6 | 3 / 5 | 11 / 14 |
| Auggie MCP | 5 / 5 | 5 / 4 | 14 / 14 |

[逐问答案与可见坐标](kedro.jsonl)显示，paired 的 k21 漏掉顶层生产函数。module 修复了检索，4K 首轮仍把集合里的字符串答成外层调用名。k4 的生产属性 store 在 module 两档都可见，但 6 次均引用创建会话的 create。Auggie 两档均缺少属性定义。k8 也有把 len 的入参当成调用名的错误。样本很小，4K 的严格引用仍落后，不能据此判断整体胜负。

Memora 词法 code.context 原生调用两档，Auggie 1.3.1 真实 MCP 每题调用一次 codebase-retrieval 再截断，按[相同规则](README.md)核对源码和 token。Qoder CLI DeepSeek-Flash 只看问题、项目名和源码，关闭补查工具。两组未跑多轮自主修复。module 的 MCP 耗时 P50/P95 为 122/196 和 129/143 毫秒，Auggie 共用一次返回，为 2067/2619 毫秒。每档仅 6 个样本，有并发构建，耗时仅供诊断。

## 原双语回归

[六个场景](../multilang/holdout.tsv)各有中英文两种问法，每档重复三次。表中为 4K / 8K。Auggie 沿用原记录。module 重新检索双语两组共 72 页，与 paired 逐页对照路径、起始行和源码均相同，复用 paired 的答案。

| 版本 | 收齐 / 12 | 答对 / 36 | 严格 / 36 | 精确引用命中 |
| --- | --- | --- | --- | --- |
| [d72](../multilang/d72-strict.jsonl) | 8 / 10 | 24 / 27 | 16 / 23 | 82/93、90/102 |
| [paired](../multilang/paired-strict.jsonl) | 12 / 12 | 33 / 33 | 30 / 31 | 104/108、106/108 |
| [Auggie 历史](../multilang/strict.jsonl) | 10 / 12 | 33 / 33 | 29 / 29 | 95/102、103/108 |

中文 Flask 媒体类型题由 3/6 到 5/6，4K 仍有一次引用普通 JSON 测试。另一个[旧集的 24 个问法](../multilang/coverage.tsv)只测检索，收齐从 10、12 提高到 16、19。命中位按 cases.tsv 的 refs 顺序记录。8K 仍漏掉 Flask 中文异常断言、ky 的空响应分支、英文超时及中文前缀处理等证据。

## 复核

沿用[原实验环境](README.md)。将 Kedro 的干净快照分别放到 sources/kedro 和 projects/kedro。独立目录执行以下命令。追加两轮时在新目录复用相同的 sources 和 budget，重新执行 module 和 auggie 的 answer，确认 digest 相同后按顺序把答案存入 repeats。双语题按[旧实验](../multilang/holdout-README.md)用 d72 和 paired 各执行一次 repeat.py。旧集覆盖位来自 measure.py inspect 的 --multilang 输出。

```sh
python3 "$T/derive.py" kedro | diff "$T/kedro.tsv" -
for engine in d72 paired module auggie; do
    python3 "$T/bench.py" fetch "$engine" --kedro
    python3 "$T/bench.py" answer "$engine" --kedro
done
python3 -I "$T/verify.py"
python3 -I "$T/../multilang/strict.py"
```

## 合并 #162 后的属性定位实验

在 8db0576 基础上新增 owner。具名测试的首条断言访问属性时，检查变量绑定、测试类名、测试名中的字段和唯一的 @property 定义。条件满足且预算足够时，先展示类声明、属性实现和测试体。其他候选可用 additional_tokens 补查。工厂返回类型仍是推断，不会写入调用图。

| 版本 | 4K 严格 / 18 | 8K 严格 / 18 | k4 引用正确的属性 / 6 | k4 整题严格 / 6 |
| --- | --- | --- | --- | --- |
| module | 11 | 14 | 0 | 0 |
| owner | 13 | 15 | 6 | 3 |
| Auggie 原记录 | 14 | 14 | 0 | 0 |

两档重新检索 6 道题。仅 k4 的输入改变，三轮各自重新请求模型。另 5 题按完整提示摘要校验，复用 module 的答案。未重新调用 Auggie。k4 两档输入相同，展示源码连同行号和路径共 272 token。原先误引 create 的 6 次均改为正确的 store 定义行，另有 3 次将 isinstance 的实参 dict 当成外层调用。初步尝试只展示测试和 getter 时仍有漏答和误引，两次其他题的请求超时，未将该探索版计入结果。此题已参与调优，不能用来估计其他仓库上的泛化效果。

用 owner 替代上方命令中的引擎名可以复测。离线脚本同时检查复用的提示摘要和答案。
