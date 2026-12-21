# chi、Flask 与 ky 的跨文件证据对照

**建议保留草稿。** 在三个未参与本轮 Rust 调优的项目上，#162 的 4K 证据收齐从 main 的 10/24 降至 6/24，严格通过从 9/24 降到 2/24。Flask 回退最多。8K 的收齐仍落后 main 一问。真实 Auggie MCP 两档分别收齐 21、22 问。

在检索前用 2ca6290 冻结[题目和评分行](cases.tsv)。每个仓库 4 道新题，各有中英文两种问法。每题要求同时找到测试和生产代码的 3 至 4 个具体位置。两种问法共享答案，统计单位为 24 个问法，只有 12 个独立场景。以下结果取自原始版本，后续消融只用于诊断。

初测使用 main 15d6a1c 与 PR 6b127df。主线合入 #165 后，在 main 0381206 与合入该主线的 PR 8eb6137 上分别重建索引并[复测 96 页](refresh.tsv)。逐页核对可见坐标与完整模型输入摘要，均与各自初测一致。下表保留初次测得的延迟和模型答案，复测未再次请求 Auggie 或模型。

## 首查与单轮问答

每格为收齐 / 严格通过。每个项目分母为 8。

| 项目 | main 4K | PR 4K | Auggie 4K | main 8K | PR 8K | Auggie 8K |
| --- | --- | --- | --- | --- | --- | --- |
| Go · chi | 4 / 4 | 3 / 1 | 8 / 5 | 4 / 4 | 5 / 5 | 8 / 6 |
| Python · Flask | 5 / 4 | 1 / 1 | 6 / 6 | 7 / 5 | 4 / 3 | 7 / 5 |
| TypeScript · ky | 1 / 1 | 2 / 0 | 7 / 5 | 2 / 0 | 3 / 2 | 7 / 4 |
| 合计 | 10 / 9 | 6 / 2 | 21 / 16 | 13 / 9 | 12 / 10 | 22 / 15 |

收齐要求所有指定行可见。答对要求所有值按顺序正确，使用[原评分规则](../../presentation/audit.py)归一化。严格通过还要求引用覆盖全部指定行且在页面内可见。本轮再要求逐项引用顺序正确也得到相同成绩。引用命中以每次回答去重后的坐标计，分母包含不可见引用。拒答仅统计明确返回 unknown 的回答。全部为可回答题。

| 版本 | 预算 | 答对 | 引用命中 | 拒答 | 测试侧收齐 | 实现侧收齐 | 至少缺一份文件 | 文件齐但缺行 | MCP P50/P95 毫秒 |
| --- | --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- |
| main | 4K | 11 | 51/78 | 1 | 13 | 12 | 7 | 7 | 70/103 |
| PR | 4K | 11 | 54/78 | 0 | 14 | 12 | 8 | 10 | 75/102 |
| Auggie | 4K | 20 | 83/93 | 0 | 23 | 22 | 1 | 2 | 1893/2613 |
| main | 8K | 14 | 56/76 | 2 | 15 | 16 | 7 | 4 | 76/96 |
| PR | 8K | 13 | 66/80 | 0 | 16 | 18 | 8 | 4 | 82/99 |
| Auggie | 8K | 18 | 83/91 | 0 | 23 | 23 | 1 | 1 | 1893/2613 |

三组均保留了 4K 已见的评分行。PR 从 4K 到 8K 多收齐 6 问，缺文件的问法仍有 8 个。PR 和 Auggie 的 4K 页面中位数分别为 38 和 12 个连续区间，展示源码连同路径、行号分别约 3147 和 4089 token。8K 分别为 47 和 16 个区间、约 6779 和 4920 token。区间多少与结果有关联，尚未证明因果。

## 失分复盘

- **未选中目标文件**。f1en 的 4K 页面保留了会话保存和配置回退，丢掉 main 原有的 tests/test_basic.py。k2en 的 8K 页面有超时和重试实现，缺整个 test/main.ts。Auggie 在 4K 已返回该文件 286–321 行。
- **同一文件中间断开**。k3en 的 4K 页面选了 test/retry.ts 的 238–250 和 255–287 行。第 253 行的第一次计数断言位于缺口，8K 仍未补上。Auggie 给出 191–283 行。f3en 的 8K 页面在 tests/test_basic.py 的 1332 行结束，1337 行重新开始，跳过异常测试。
- **证据齐全仍答错**。PR 的 4K 页面有 6 问收齐，其中 4 问未严格通过。g1en 把方法 Match 答成实参 HEAD。g2zh 给对了 RawQuery，却引用检查是否为空的第 50 行，题目要求拼接路径的第 51 行。k4en 把错误文案当成断言方法，k4zh 引用了类型文档中的 URL。Auggie 的 k4 两种问法也均未严格通过。严格评分不接受同值的其他行。

## 四项独立消融

在 6b127df 的临时副本中，每次只关闭一项，保留其他逻辑。每组 48 次原生检索，含重编译对照共 240 次。对照与原 PR 的评分行命中、区间数和展示 token 数逐页一致。各项只测检索，没有追加模型作答。

| 单项变更 | 4K 收齐 | 8K 收齐 | 相对 PR 的 4K 新增 / 丢失 |
| --- | ---: | ---: | --- |
| 对照 | 6 | 12 | 0 / 0 |
| 跳过查询扩展 | 7 | 15 | 2 / 1 |
| 跳过 plan.focus | 11 | 12 | 9 / 4 |
| 使用 plan.order 替代 continuous_order | 6 | 12 | 0 / 0 |
| 跳过 assertion_paths 和 diagnostics | 6 | 12 | 0 / 0 |

关闭 focus 后，Flask 4K 从 1/8 到 7/8，但 chi 重定向和 ky 前缀两道题的中英文问法全部丢失。跳过扩展在 8K 恢复 f3zh、g4zh、k3zh。下一步优先检查重排是否挤掉已匹配的测试与实现，保留原始候选中的可靠配对，再用局部连续区间覆盖同一测试内的相关断言。应另取新题验证改动。

## 复核

在仓库根目录用 Python 标准库运行以下命令。[逐题记录](runs.jsonl)包含可见坐标、回答、提示摘要、耗时和 token 数。[消融表](ablation.tsv)每一位按题库 refs 顺序表示该行是否可见。离线脚本复算坐标命中与问答得分，源码和 token 仅在采集时核对。

```sh
python3 eval/evidence/budget/assertions/multilang/verify.py
```

| 目录 | 仓库与标签 | 提交 |
| --- | --- | --- |
| chi | go-chi/chi v5.2.1 | 71307f9b7e4e9527638bc951c42b782cd1560331 |
| flask | pallets/flask 3.1.1 | 7fff56f5172c48b6f3aedf17ee14ef5c2533dfd1 |
| ky | sindresorhus/ky v1.7.5 | f9a9f3889752d033f06335868fc44877fca04953 |

在线复测沿用[原实验环境](../README.md)。在独立空目录的 sources/ 和 projects/ 各放一份上述干净 Git 快照。分别将 15d6a1c 和 6b127df 用 `cargo build --release --locked --bin memora` 构建，复制到实验目录，命名为 main 和 memora。E 指向本仓库 eval/evidence/budget/assertions 的绝对路径。下列命令会将公开项目交给 Auggie 并调用在线模型。

```sh
for engine in main memora auggie; do
    python3 "$E/cross/measure.py" fetch "$engine" --multilang
    python3 "$E/cross/measure.py" answer "$engine" --multilang
done
cat main.jsonl memora.jsonl auggie.jsonl > runs.jsonl
```

复现消融时，依次在独立构建中按表修改 compact.rs 的 compact 函数或 compact/candidates.rs 的 collect 函数。跳过扩展时令 expanded 等于原始 q。用各自独立的二进制名执行 fetch，以 inspect 替换 answer 输出逐题命中位、区间数与展示 token 数。

Memora 每档分别调用词法模式 code.context，按 cl100k_base 检查完整 JSON。Auggie 1.3.1 等待索引完成，每问一次 codebase-retrieval，两档共用一次响应和耗时。三组统一转成路径、行号和源码，再按 4096 或 8192 token 保留完整行，核对本地源码。MCP 耗时不含索引与生成，Auggie 有索引预热请求，机器负载与网络未隔离。每组单独打乱问法与预算，Qoder CLI 的 DeepSeek-Flash 只看问题、项目名和所给代码，不能补查。每个条件仅生成一次，共 144 次。单轮问答有随机性，无法据此推断完整 Agent 工作流、其他项目或 Auggie 的服务端预算策略。

## 后续保护测试套件

在原有 24 题上增加了 focus_tests，先保留与题目直接相关的测试套件，再进行原有代码图和 MMR 排序。旧题证据收齐从 PR 当前版本的 4K 6/24、8K 12/24 提高到 4K 16/24、8K 18/24。

留出题见 holdout.tsv 和 holdout-README.md。6 道新题的中英文问法均在 4K、8K 收齐，结果只代表检索完整性，尚未代表新的 Agent 严格通过率。
