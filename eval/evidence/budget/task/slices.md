# 语句检索与跨仓验收

2026-12-22。基线为 `556fe52e276d331914d6a55f04ca7b19c8efa93b`，对照本分支工作树。用 release CLI 的词法检索在相同项目路径上分别调用 MCP `code.task`。每个版本单独创建数据库，每条响应校验源码行、去重、JSON 字节数及 cl100k_base 上限。表中完整命中要求首轮返回所有标注位置。[逐题位置记录](slices.tsv)保留四组结果。

| 数据集 | 预算 | 基线 | 去规则等改动，关闭新增切片 | 开启语句，关闭依赖扩展 | 完整版本 |
|---|---:|---:|---:|---:|---:|
| 新仓库 /65 | 2048 | 21 | 21 | 25 | 25 |
| 新仓库 /65 | 4096 | 30 | 31 | 37 | 37 |
| 新仓库 /65 | 8192 | 40 | 41 | 43 | 44 |
| Rust ignore /150 | 2048 | 87 | 85 | 87 | 87 |
| Rust ignore /150 | 4096 | 111 | 110 | 110 | 110 |
| Rust ignore /150 | 8192 | 125 | 125 | 125 | 125 |
| TinyDB /16 | 2048 | 8 | 8 | 9 | 9 |
| TinyDB /16 | 4096 | 10 | 10 | 11 | 11 |
| TinyDB /16 | 8192 | 15 | 15 | 15 | 15 |

**结论。** 新仓库 4K 完整率从 46.2% 到 56.9%，8 问由缺变全，1 问由全变缺。仅计算函数内部两处位置，2K、4K、8K 依次从 57、71、87 提高到 64、81、92，分母均为 130。4K 主要增益来自语句候选，单独打开依赖扩展在这个预算下没有增加整题命中。8K 依赖扩展多命中 1 题。Rust 4K 退步 1 题，2 问转好、3 问转差，关键行由 388/450 到 387/450。TinyDB 4K 多命中 1 题。没有根据独立集结果回改引擎。

| 独立集 | 题数 | 2K 基线 → 新版 | 4K 基线 → 新版 | 8K 基线 → 新版 |
|---|---:|---:|---:|---:|
| more-itertools 10.6.0，Python | 24 | 3 → 6 | 6 → 10 | 11 → 14 |
| go-humanize v1.0.1，Go | 17 | 6 → 5 | 10 → 11 | 14 → 14 |
| lodash-es 4.17.21，JavaScript | 24 | 12 → 14 | 14 → 16 | 15 → 16 |

## 遗漏归因

`+` 表示命中，基线无追踪时用 `-` 表示缺失。先用最终响应复核坐标，再对缺失位置逐级归因。C 表示没进入候选范围。R 表示进入候选但没进入排序计划，包含得分、文件和行数截断。B 表示排进计划但最终预算页未选中，包含前缀、块边界和尾部填充的影响。B 也可能通过改善排名解决。这三个标签只能定位丢失环节。

| 4K | 命中 | C | R | B |
|---|---:|---:|---:|---:|
| 新仓库 | 124 | 39 | 15 | 17 |
| Rust ignore | 387 | 17 | 0 | 46 |
| TinyDB | 32 | 1 | 0 | 7 |

独立集到 8K 仍有 39 个候选缺失和 15 个排序缺失。仅扩大回答预算难以补齐。4K 独立集响应中标注文件以外的非空行占比从 69.2% 到 67.9%，这些行可能有辅助价值，不能直接当作错误率。评测期间并发运行了其他测试，不据此推断性能变化。

## 数据边界与复现

Rust 和 TinyDB 用于开发回归。独立集在改动检索代码前固定了三个发布包、摘要、抽样规则与题目。生成脚本 SHA-256 为 `dade0c97f7b55fdcdeb0260d77cad8631eafe6237c011b3fbd816426bed2bd10`。从符合条件的顶层函数中按路径和函数名的哈希排序，每仓最多 24 个。用英文文档摘要去掉精确函数名作为查询，并在源码副本中清空对应文档行。标注声明行、首个分支或赋值行和最后的显式返回或产出行。问题与标注保存在检索目录外，只有问题传给 MCP。命中位置为自动生成的代理指标，可能包含嵌套函数等噪声。该集合覆盖三种编程语言，未验证新仓库的中文提问、拒答、向量召回或模型作答。未重测线上 Auggie。

从仓库根目录运行，`before` 是在基线提交用相同构建选项保存的二进制。生成器会下载并校验固定归档，工作目录应为空。Rust 和 TinyDB 快照沿用 [结构化评测](structural.md) 的 Git 树。

```sh
cargo build --locked --release --no-default-features --features cli --bin memora
task=eval/evidence/budget/task
out=$(mktemp -d)
python3 -B "$task/holdout.py" "$out"
run_stages() {
  uv run --no-project --with tiktoken python -B "$task/stages.py" "$@"
}
run_stages holdout "$out" "$before" "$out/before.tsv"
MEMORA_EVIDENCE_SLICES=0 run_stages holdout "$out" target/release/memora "$out/no-slices.tsv" --trace
MEMORA_EVIDENCE_FLOW=0 run_stages holdout "$out" target/release/memora "$out/no-flow.tsv" --trace
run_stages holdout "$out" target/release/memora "$out/final.tsv" --trace
run_stages rust "$ignore" target/release/memora "$out/rust.tsv" --trace
run_stages tiny "$tinydb" target/release/memora "$out/tiny.tsv" --trace
uv run --no-project --with tiktoken python -B "$task/federation.py" target/release/memora
```

## 跨仓与外部源

真实 MCP 进程连接两个独立 Git 根，验证同路径不同内容同时入选、共同预算、按仓回读、越界别名、错仓与修改后失效。SDK 测试覆盖同路径、版本限制、增量更新与删除、串行可见性、重开续传、缓存权限和撤权失效。GitHub 分页复用与拒绝访问采用模拟 HTTP 响应。上述多仓用例验证功能，尚未衡量大规模多仓的排名质量。
