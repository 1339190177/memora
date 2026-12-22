# #212 · 可以只嵌入部分符号吗？

[预注册](protocol.md)和[输入指纹](fixtures.sha256)在首次检索前冻结。三个仓库使用相同的检索代码与默认融合器，分别评分。全量是基准，cut 是按价值顺序达到 90% 逻辑符号覆盖后停止，online 从同一截点按需补齐。门槛同时约束质量、等待和总成本。

**保留后台全量补齐。** 只做 90% 会损害真正被延后的目标，按初搜文件补齐也仅恢复其中一部分。结果支持继续渐进开放检索，不支持永久丢弃尾部任务。此次只增加实验工具，默认策略、用户数据库和运行时接口不变。

## 结果

所有数字使用含 #218 的检索代码（`a599519`），固定同一题序。按全量 / 90% 截断 / 在线补齐排列。命中为题数，P95 为毫秒，墙钟为秒。

| 仓库 | 文件前五 | 精确符号前十二 | 首查 P95 | 构建及查询总墙钟 |
| --- | --- | --- | --- | --- |
| [gpui-kit 24 题](gpui/pairs.tsv) | 21 / 17 / 17 | 20 / 10 / 13 | 116.72 / 113.92 / 244.52 | 73.46 / 67.02 / 67.72 |
| [Pero 88 题](pero/pairs.tsv) | 63 / 63 / 63 | 60 / 60 / 60 | 347.04 / 329.84 / 665.72 | 192.62 / 178.41 / 186.10 |
| [Memora 20 题](memora/pairs.tsv) | 13 / 13 / 13 | 12 / 12 / 12 | 73.82 / 68.99 / 94.91 | 29.45 / 26.71 / 26.93 |

- [gpui-kit 新题](gpui.tsv)中，12 个延后目标的符号命中从 10 降至 0，在线组恢复第 6、10、24 题。8 道低引用题从 7 降至 0，恢复到 2。第 2、4、14、22 题在截断和在线最终返回页里都找不到目标文件。第 20 题在线时文件已排第一，精确符号仍未进入前十二。[逐题证据](gpui/queries.tsv)
- [Pero](pero/queries.tsv) 和 [Memora](memora/queries.tsv) 的所有目标都在保留组。Memora 也没有低引用目标。两组回归结果不能证明被延后的符号不值得嵌入。gpui-kit 刻意过采样了延后目标，也不能把它的总体降幅外推到真实流量。
- 全部在线组均超过预注册的 P95 上限。累计成本下降与单次交互变慢可同时发生。在线等待仅是增量的一部分，实际写入后还需重搜。

| 仓库 | 总 token（全量 / 截断 / 在线） | 在线新增输入 | 跨题复用次数 | 累计补齐等待 ms | 其中推理 ms |
| --- | --- | ---: | ---: | ---: | ---: |
| [gpui-kit](gpui/summary.tsv) | 611554 / 558950 / 561447 | 146 | 272 | 291.24 | 282.76 |
| [Pero](pero/summary.tsv) | 1464714 / 1364420 / 1378504 | 881 | 234 | 1940.43 | 1894.87 |
| [Memora](memora/summary.tsv) | 240230 / 217608 / 218146 | 22 | 6 | 76.20 | 72.65 |

首次试跑发现只按路径查询会扫描引用表。补上项目条件后，SQLite 可以按项目、路径、文件和符号逐级定位。在 #218 合入前后均用优化后的查询跑过三库。gpui-kit 的配对得失相同，Pero 三组精确符号均从 61 变为 60。仅报告最终代码的一轮时间，机器未隔离，固定执行顺序，结果不作为生产延迟承诺。

## 方法

1. 在 M4 Max 上用 llama-server b12973、Metal、Qwen3-Embedding-0.6B Q8_0 和 32 个槽位运行。使用 [P0.5](../partial/README.md) 的 Pero、[#211](../fairness/README.md) 的 Memora 以及新建的 gpui-kit 冻结库。每个库只有一个项目。保留已绑定的输入键、项目源码和实际填充次序。SQLite 主库只读，新建空白的连接级向量表，调用生产队列的文本准备、推理和带键校验的提交逻辑。实验不使用原库向量作检索或补齐结果。
2. 逐批重放 `code_filled.seq`，最多 32 条且遵守上下文上限。模块全部保留，符号按物理输入覆盖的逻辑行累加至至少 90%，然后单独计量剩余批次。全量和截断共享相同的前缀计量。这里没有重新训练价值预测器。此前 Pero 报告使用向下取整，本轮至少覆盖 90%，因此保留 80,405 个输入，比此前多一个。
3. 先在全量上检索，再清空尾部向量测截断，最后从相同截断状态测在线补齐。三个方案均按题号顺序每题一次，单进程串行，使用已加载模型。查询过程只收到问题文本，目标路径、符号及行号只在评分时使用。文件前五按路径去重，精确符号前十二同时匹配文件、名称与起始行。
4. 在线组先搜一次，再从前八个不同文件各选最多 32 个原本被延后的输入。按首个符号 ID 排序，先对同题多个命中文件的输入取并集，再扣除先前查询已补齐的项。只在有新增输入时重新编码问题并检索。实际使用的向量在后续问题间保留。读取命中文件本身是这个方案的前提，初搜漏掉的文件可能始终得不到补齐。
5. 首查 P95 用每题从发起到最终结果返回的时间计算，含在线组初搜、筛选、队列排序、补齐推理、提交和重搜。无跨请求并发。补齐等待包括文件筛选到提交，不含重搜。推理时间是客户端观测的模型调用耗时，含 HTTP。总 token 取服务端用量，计入摘要、查询和重搜。总墙钟为索引前缀、可选尾部、在线队列初始化与各题耗时之和。测量从摘要阶段开始，不含 Git 扫描、模型加载、预热、实验掩码切换或离线评分。临时表不模拟磁盘持久化。
6. 每库四张表分别列出构建量（`build.tsv`）、逐题时间与排名（`queries.tsv`）、相对全量的逐题增减（`pairs.tsv`）、三方案成本与否决项（`summary.tsv`）。`bindings.sha256` 校验填充顺序与输入键。排名 0 表示未命中。引用分层与是否延后为两条独立轴，不能相加。关联多个符号的输入只计一次推理。

## 复现

在仓库根目录，设置 SERVER、MODEL、GPUI、MEMORA 和 PERO 为本地模型服务二进制、GGUF 与三个 Git 仓库的绝对路径。保留完整历史及指定提交，18885 端口须空闲。下例从新目录构建，也可使用现有的同版本冻结库。新建库按建库时的实际顺序截断，请核对绑定指纹和样本分层后再比较。

```sh
set -eu
export SERVER MODEL GPUI MEMORA PERO
export WORK="$(mktemp -d)"
cargo build --locked --release -p memora --bin memora
cargo build --locked --release -p memora-code --features partial-bench --example selective
PYTHONPATH=eval/indexing python3 - <<'PY'
import bench, partial, selective, os
from pathlib import Path
from types import SimpleNamespace
for name, (commit, _) in selective.REPOS.items():
    bench.PERO = commit
    partial.build(SimpleNamespace(directory=Path(os.environ["WORK"])/name,
        source=Path(os.environ[name.upper()]),server=Path(os.environ["SERVER"]),
        model=Path(os.environ["MODEL"]),binary=Path("target/release/memora").resolve()))
PY
for repo in memora gpui pero; do
  python3 eval/indexing/selective.py "$repo" --directory "$WORK/$repo" \
    --server "$SERVER" --model "$MODEL" --out "$WORK/$repo-results"
done
```

原始命中路径随本地运行结果保存。无需模型可校验已提交的题集与逐题记录、重算汇总、得失和门槛，无法仅凭这些表独立验证模型实际执行或源码相关性。

```sh
python3 eval/indexing/selective.py check
python3 eval/indexing/test_selective.py
cargo test --locked -p memora-code --features partial-bench --example selective
```
