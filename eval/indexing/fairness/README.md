# #211 · Graph 与混合调度的公平性

[实验前判定标准](protocol.md)限定了两个仓库、同一套融合器、逐题判定方法与性能门槛。结果只用于判断是否值得替换默认值。

**保留 file 默认值。** 两库各 40 个掩码，共 4,320 次检索。Graph 和 hybrid 能让更多低引用文件提早获得向量，但两库都有早期文件命中损失。生产代码和默认融合器保持不变。

## 相同预算下的召回

每格依次为 file / graph / hybrid 的命中题数。本轮将三种顺序交给同一版本的检索代码（`79a59b4`），与历史报告使用的排序实现存在差异。不能把不同版本的文件和符号命中数相减来估算调度收益。

| 仓库 | 尾部预算 | 文件前五 | 精确符号前十二 |
| --- | ---: | ---: | ---: |
| Pero 88 题 | 15 s | 47 / 45 / 45 | 47 / 49 / 49 |
| Pero | 125k token | 47 / 45 / 45 | 47 / 49 / 49 |
| Pero | 40 s | 52 / 55 / 55 | 48 / 52 / 52 |
| Pero | 350k token | 53 / 55 / 55 | 49 / 52 / 52 |
| Pero | 80 s | 59 / 60 / 61 | 52 / 56 / 58 |
| Pero | 900k token | 63 / 62 / 63 | 59 / 60 / 60 |
| Memora 20 题 | 3 s | 7 / 5 / 5 | 4 / 4 / 4 |
| Memora | 10 s | 9 / 10 / 10 | 7 / 8 / 8 |
| Memora | 80k token | 9 / 11 / 11 | 7 / 8 / 8 |
| Memora | 150k token | 14 / 14 / 13 | 12 / 12 / 12 |

- [Pero 逐题得失](pero/pairs.tsv)中，40 秒时两个候选策略各新增 7 个文件命中、丢失 4 个。900k 时 hybrid 与 file 总数相同，但新增第 51 题、丢失第 81 题。125k 时加入 Git 变更无变化，公共接口找回第 28 题文件并丢失第 53 题，独立调用者丢失第 28 题文件并增加第 80 题符号。15 秒时加入 Git 变更丢失第 17 题文件。
- [Memora 逐题得失](memora/pairs.tsv)中，3 秒时两种候选都丢失第 12、17 题文件，符号新增第 2 题、丢失第 17 题。逐项加入变更无变化，公共接口丢失第 8 题文件，调用者增加第 2 题符号。初始查询提示在两库的四个短窗口都没有改变这两个指标的逐题命中。未单独消融持续查询中的动态反馈。

## 持续查询与公平性

| 仓库 | 策略 | 后台输入/s | 查询 P95 ms | 低引用文件最长等待 s | 提示更新 |
| --- | --- | ---: | ---: | ---: | ---: |
| [Pero](pero/live.tsv) | file | 531.11 | 144.78 | 149.57 | 36 |
| Pero | graph | 371.52 | 320.17 | 204.30 | 44 |
| Pero | hybrid | 435.42 | 172.78 | 182.45 | 46 |
| [Memora](memora/live.tsv) | file | 538.27 | 45.26 | 25.23 | 59 |
| Memora | graph | 529.34 | 47.51 | 1.66 | 61 |
| Memora | hybrid | 533.74 | 47.48 | 1.71 | 62 |

六轮均完整排空且逐批顺序复核通过。Pero 每轮 79,481 个唯一输入、2,484 批、78 次查询。Memora 每轮 13,582 个输入、425 批、107 次查询。运行次序为 file、hybrid、graph，主机未隔离，单次运行不能排除系统负载和运行顺序的影响。

[Pero 静态预算](pero/costs.tsv)在 40 秒时，低引用文件覆盖从 3/1,486 提升到 1,484/1,486。但持续查询下，最后一个低引用文件的等待时间反而增长，两个候选的吞吐也都低于基线的 90%。[Memora 静态预算](memora/costs.tsv)在 10 秒时，覆盖从 10/246 提升到 246/246，持续查询的性能指标也通过，但仍有文件召回损失。即使忽略性能数据，单凭逐题结果也不满足切换条件。

## 实验设计

- 在 [Pero bab5d833](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 原始 40 题和盲测 48 题上，使用既有 P0.5 冻结库。题号 1–40、41–88 对应两套题。第二个仓库为 [Memora 2453c5f2](https://github.com/phodal/memora/tree/2453c5f2d5e1c1c0bd1a68f113b5a4dbdf466f4a)，使用按源码编写的 [20 题](memora.tsv)。两组都不作为独立盲测。
- 每库各用一份 SQLite 快照，固定 `MEMORA_PARTIAL_FUSION=legacy`，从模块完成后的相同可见向量集合出发。新问题及答案只传给评分器。尾部调度器取固定提交往前跳过 16 个非合并提交之后的四条标题作为查询，保留最多 32 个不同命中路径。
- 短窗口按 round → changed → public → incoming → graph 依次加入最近一次提交涉及的文件、公共接口标记、独立调用者、查询路径。增量依赖加入顺序。file、Graph、hybrid 都启用相同初始查询提示。按整批提交截断，两个预算轴各自比较，时间包含排序、推理和临时表写入。Pero 沿用 [P1.1](../priority/README.md) 的四个消融对照与[分阶段实验](../hybrid/README.md)的三条完整批次轨迹，核对绑定指纹后在当前代码上统一重算检索。Memora 七种顺序全部新测。每个时间点只有一次采样。
- 文件前五按去重后的路径判定。精确符号前十二同时匹配路径、名称、起始行。每个仓库的 `pairs.tsv` 同时给出相对 file 与相对前一步消融的逐题增减，`ranks.tsv` 中 0 表示未命中。低引用文件没有已解析的外部导入或跨文件调用者，且仍有尾部输入。别名共享一次推理，所有涉及文件都计覆盖。等待从尾部开始计到该文件首次新增符号提交，未全部覆盖时最长等待记为 `-`。
- 持续查询另起一轮，三种策略均在 M4 Max、Metal、llama-server b12973、Qwen3-Embedding-0.6B Q8_0 上实测。Pero 每 32 批、Memora 每 4 批开始前循环做一次真实混合检索，从增长中的索引取前 12 个结果更新提示。约束查询频率按工作量计算，前台与后台在批次边界交替，不包含已在途请求的排队等待。吞吐按总墙钟计算，含查询和重排。此实验不覆盖无限前台积压或不停加入新任务的情况。
- 每轮断言全部唯一输入恰好提交一次，积压清零。还原初始掩码，按原批次位置逐次注入记录的路径提示，逐批核对有序输入 ID。该复核不计入吞吐。校验细节见 [priority_trace.rs](../../../crates/code/examples/priority_trace.rs)。

## 复现

先按[部分索引实验](../partial/README.md)准备 Pero 快照及匹配的 SERVER、MODEL 和本地 PERO 源仓库，保留完整 Git 历史。Memora 使用同一建库函数与指定提交。执行时保留 18885 端口，输出目录应为新目录。下例重新采集，时间预算结果受负载影响。

```sh
set -eu
SNAP="${SNAP:-$work/frozen}"  # work 沿用部分索引建库步骤，或提前设置 SNAP
cargo build --release --locked -p memora --bin memora
cargo build --release --locked -p memora-code --features partial-bench --example priority_trace --example partial_index
export WORK="$(mktemp -d)" SERVER MODEL
PYTHONPATH=eval/indexing python3 - <<'PY'
import bench, partial, fairness, os
from pathlib import Path
from types import SimpleNamespace
bench.PERO = fairness.COMMITS["memora"]
partial.build(SimpleNamespace(directory=Path(os.environ["WORK"])/"new", source=Path.cwd(),
    server=Path(os.environ["SERVER"]), model=Path(os.environ["MODEL"]),
    binary=Path("target/release/memora").resolve()))
PY
for repo in memora pero; do
  db="$WORK/new"
  if [ "$repo" = pero ]; then db="$SNAP"; fi
  for mode in live trace grade; do
    python3 eval/indexing/fairness.py "$mode" "$repo" "$db" "$WORK/$repo" --server "$SERVER" --model "$MODEL"
  done
done
```

无需模型即可检查提交的配对结果、预算、吞吐与查询 P95，并重算默认策略的否决项。原始向量、输入 ID 轨迹与动态查询结果保留在本地，离线检查无法复核实际执行顺序。

```sh
python3 eval/indexing/fairness.py check
python3 eval/indexing/test_fairness.py
```
