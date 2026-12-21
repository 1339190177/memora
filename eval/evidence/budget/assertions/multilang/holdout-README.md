# 测试与实现的严格引用复测

**4K 下两组均有 10/12 个问法收齐证据。** 在证据齐全的 30 次作答中，Memora 严格通过 23 次，Auggie 通过 29 次。8K 下 Memora 仍有同一对中英文问题缺证据。前版报告的 18/18 有误，现用逐题坐标和模型原始答案复算。

## 同仓库新题

[题目](holdout.tsv)在 cf7f860 冻结，覆盖 chi、Flask 和 ky 各两个场景。每题中英文各问一次，需要三处具体证据。每个问法在固定页面上独立作答三次，共 144 次。重复作答用于观察稳定性，独立场景仍只有六个。未根据这些回答修改生产代码。

| 引擎 | 预算 | 收齐 / 12 | 答对 / 36 | 严格通过 / 36 | 每轮严格通过 / 12 | 三轮均通过 / 12 | 精确引用 / 总引用 |
| --- | --- | ---: | ---: | ---: | --- | ---: | --- |
| Memora | 4K | 10 | 29 | 23 | 7、7、9 | 3 | 97/108 |
| Auggie | 4K | 10 | 33 | 29 | 10、9、10 | 9 | 95/102 |
| Memora | 8K | 10 | 29 | 20 | 6、6、8 | 3 | 95/107 |
| Auggie | 8K | 12 | 33 | 29 | 9、9、11 | 7 | 103/108 |

- chi 的 g5en 在 8K 下，两组均三次未通过。Memora 三次都答出正确的键名，却引用了 middleware/url_format.go 第 14 行的键声明。题库指定第 70 行实际写入上下文的位置。题目问键名，声明也能说明键名，严格行号规则会扣掉这种答案。
- Flask 的 f6en 和 f6zh 中，Memora 两档都缺少 src/flask/json/provider.py 第 163 行的默认值声明，共 12 次作答全部未严格通过。4K 英文回答三次都给出了正确的媒体类型，但引用的是第 192 行文档。
- 4K 只有 Memora 的 f5zh、k6en 和 k6zh 三轮均通过。即使答对次数不变，扩大预算后选择的证据也可能改变。样本不足以断言更大预算通常更差。

## 既有调优集

[原有 24 个问法](cases.tsv)另外对当前 Memora 做了 48 次单轮作答。4K 收齐 16、答对 15、严格通过 11，8K 收齐 18、答对 17、严格通过 14。与[此前单轮结果](README.md)对照，重排改动前的 PR 严格通过 2、10，Auggie 为 16、15。这两组是历史对照。调优集和新题分开统计。

## 评分和复现

Memora 用 9215d2f 构建的 current162，分别原生调用词法 code.context。与首次留出题采集的 24 页逐一核对，坐标与模型输入摘要全部一致。Auggie 复用真实 1.3.1 MCP 留出题响应，每问一次，分别截到两档。按[相同的源码快照与渲染流程](README.md)核对行号、内容及预算。首轮分别作答，后两轮打乱两组顺序。每次使用独立的 Qoder CLI DeepSeek-Flash，关闭工具，无补查，不提供评分行与答案。

按[统一评分](../../presentation/audit.py)归一化各项值。答对要求数量和顺序正确，严格通过还要求每个值对应的路径和行号与题库一致、且在页面中可见，使用 ordered 字段。精确引用按每个回答去重后的可见金标引用数计算。无法解析的回答严格计失败，不产生可解析引用。没有无答案题，无法衡量拒答能力。

从仓库根目录运行标准库复核脚本。它读取[新题坐标及三轮回答](strict.jsonl)和[原题坐标及单轮回答](current162.jsonl)，校验题库摘要和条件覆盖。源码及提示摘要的一致性在采集时核对。

```sh
python3 -I eval/evidence/budget/assertions/multilang/strict.py
```

在线重跑需要[原实验环境](README.md)，在新的实验目录内放好两套公开快照和 current162 二进制。E 指向本仓库 eval/evidence/budget/assertions 的绝对路径。以下操作会调用在线检索和模型。重跑三轮时默认全部打乱顺序。

```sh
python3 "$E/cross/measure.py" fetch current162 --holdout
python3 "$E/cross/measure.py" fetch auggie --holdout
python3 "$E/multilang/repeat.py"
python3 "$E/cross/measure.py" fetch current162 --multilang
python3 "$E/cross/measure.py" answer current162 --multilang
```
