# P1.2 · 常驻矩阵越过 65,536 行时的表现

基线为 [#202 合入 #203 后的 c9d8ec9](https://github.com/phodal/memora/commit/c9d8ec973be9968fd55ba6cd458f3bbd9e6920e9)。固定上限 256 MiB，正好装下 65,536 行 1,024 维 FP32 向量。多写入一行正文也会让后续请求切换到 SQLite 流式扫描。

## 回归结果

在 84,326 行时，macOS 的查询 P95 下降 43.7%，Docker CPU 下降 33.4%。Docker 读取进程的峰值 RSS 增加 91.6 MiB。macOS 在 65,535 和 65,536 行的 P95 分别增加 2.8% 和 3.6%。样本量不足以判断小幅变化能否稳定复现。

| 投影 | macOS P95 (ms) | Docker 4 GiB P95 (ms) | macOS 峰值 RSS (MiB) | Docker 峰值 RSS (MiB) |
| --- | ---: | ---: | ---: | ---: |
| 65,535 符号 | 232.23 → 238.62 | 149.04 → 142.57 | 643.6 → 640.7 | 728.0 → 727.3 |
| 65,536 符号 | 74.04 → 76.73 | 155.13 → 140.91 | 644.1 → 644.4 | 775.2 → 774.8 |
| 65,536 符号 + 1 正文 | 281.20 → 148.20 | 347.14 → 216.08 | 916.7 → 653.4 | 775.2 → 780.5 |
| 65,537 符号 | 236.69 → 143.48 | 292.66 → 204.99 | 1,156.8 → 653.4 | 775.2 → 780.5 |
| 84,326 符号 | 296.62 → 166.91 | 357.23 → 237.75 | 1,422.3 → 805.6 | 775.2 → 866.8 |

表内为基线 → [新版 fce23b1](https://github.com/phodal/memora/commit/fce23b1)。两轮交换先后顺序，排除有并行编译和测试的开发轮次。每格每版本合并 80 次查询，P95 取排序第 76 项。RSS 取 getrusage 报告的读取进程截至该阶段的累计峰值，两轮取大值，包含临时表和分配器保留的内存，不含独立模型进程。预热后基线仅前两组常驻，新版五组全部常驻，已核对 matrix.dot 的实际执行次数。两个平台共 800 对结果完全一致，文件与符号排名无变化。[完整汇总](matrix.tsv)还列出 P50、预热耗时中位数和发生变化的题号。

另跑一轮 Docker 读取容器限 2 GiB 的检查。预算降至 256 MiB，65,536 行仍常驻，P95 为 145.04 ms。加一条正文后记录 `matrix.fallback memory 65537 268435456`，P95 为 275.66 ms。65,537 和 84,326 个纯符号同样回退，P95 分别为 288.85 和 350.90 ms，峰值 RSS 均为 752.0 MiB。200 次结果与 Docker 基线一致。该轮验证回退行为，未在 2 GiB 下另跑旧版。

同一平台、同一阶段、同一题逐项比较序列化查询结果的 BLAKE3 摘要，覆盖候选顺序、位置和相似度。跨平台使用各自的基线。旧版与新版在每个阶段都保留相同的检索语义，包括小矩阵原有的候选裁剪规则。越过旧边界时继续打分全部候选，点积按原流式路径的维度顺序累加，每组并行处理 8 行。在 macOS 上直接扩大 Accelerate 路径曾改变相似度的末位，即使文件与符号名次相同，完整结果比较也能发现这个差异。

## 如何决定是否常驻

- 每个读取端保留一个项目。同步时取 512 MiB、有效总内存的 1/8、可用内存加本矩阵已分配容量之和的 1/4 以及可选的 `MEMORA_INDEX_MATRIX_MIB` 中的最小值，向下取整至完整向量行。这个预算只针对 FP32 数据。进程还需保存绑定、SQLite 页缓存和候选。多个读取端各用自己的预算。
- macOS 读取物理内存、空闲页和非活动页。Linux 读取 /proc/meminfo 和标准挂载点上可见的 cgroup v1/v2 各级内存限制，用当前使用量扣除非活动文件缓存估算压力。无法探测总量时按 256 MiB 封顶，缺少可用量时省略该项。比例是保守的初值，无法保证进程不会遇到内存不足。
- 首次载入前按已填充的引用计数，同一向量的多个绑定分别占行。增量装载也检查容量。超限时释放整份矩阵，使用 SQLite，快照修订或预算恢复后可重建。正文消耗矩阵空间，保持独立的就绪语义。
- `MEMORA_INDEX_MATRIX=0` 强制流式扫描。`MEMORA_INDEX_MATRIX_MIB=256` 把向量上限降到至多 256 MiB。`MEMORA_INDEX_PROFILE=1` 下，`matrix.capacity` 记录约束、行上限和字节预算，`matrix.fallback` 记录原因、发现超限时的行数和字节预算。原因包括 `ceiling`、`memory`、`pressure`、`configured` 和 `load_error`。

## 测量范围

[Pero bab5d833](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 的同一份已完成摘要快照。共 84,326 个符号和 4,770 个模块绑定，模块不占此矩阵。每轮启动一个常驻 Rust 读取进程，在私有副本上通过真实队列和模型补一条正文，再用只读连接和带索引的临时表控制可见绑定。按填充顺序、引用 ID 展开符号。依次测试 65,535 行、65,536 行、加一条正文、用一条符号替换正文、全量符号。每次更新临时修订号触发同步，同一 CodeIndex 和 VectorCache 贯穿五个阶段。无修订号变化的增量追加另有单元测试。

各阶段先计时一次 warm，再依次运行 [40 题](pero.tsv)，limit 为 12。每题都请求真实 llama-server 编码，计入 Git 可见性、检索、图扩展和结果组装，不含快照复制、预热、模型启动、JSON 摘要计算或后台建库。临时投影会影响 RSS 和数据库访问开销。首阶段还包含冷文件缓存的影响。数字用于同平台、同阶段新旧比较，不能推算冷启动、并发 P95 或索引吞吐。

- macOS 27.3，Apple M4 Max，64 GiB，llama-server b12973，`-ngl 99`。
- Linux arm64，Colima 虚拟机共 4 vCPU 和 6 GiB。Docker 内运行读取端与 llama-server b13559，两容器共享网络命名空间和虚拟机 CPU，分别限 4 CPU、4 GiB。低内存检查单独将读取容器限为 2 GiB。模型使用 `-ngl 0 -t 4 -tb 4`。
- 两端都用 [Qwen3-Embedding-0.6B Q8_0](partial.py) 同一权重，服务构建不同。Linux 镜像为 `ghcr.io/ggml-org/llama.cpp@sha256:2819eb6e66a3748779389ee00ad9fa3b70671db6f066fa259931b732b5e72c10`。

## 复跑

从仓库根目录运行。设置 SERVER、MODEL、PERO 指向本机可执行文件、权重和包含指定提交的 Pero 仓库，SNAP 指向不存在的绝对路径。建库会等待摘要全部完成。已有同一冻结库时跳过建库，确保没有写入端和未合并的 WAL。

```sh
cargo build --release --locked --bin memora
python3 eval/indexing/partial.py build "$SNAP" --server "$SERVER" --model "$MODEL" --source "$PERO"
sqlite3 "$SNAP/index.sqlite" 'PRAGMA wal_checkpoint(TRUNCATE);'
base=$(mktemp -d)
git archive c9d8ec9 | tar -x -C "$base"
cp crates/code/examples/matrix_replay.rs "$base/crates/code/examples/"
cp crates/code/Cargo.toml "$base/crates/code/"
python3 - "$base/crates/code/Cargo.toml" <<'PY'
from pathlib import Path
import sys
path = Path(sys.argv[1])
lines = path.read_text().splitlines(True)
out, i = [], 0
while i < len(lines):
    if lines[i].startswith("[[example]]") and i + 1 < len(lines) and 'name = "priority_trace"' in lines[i + 1]:
        i += 1
        while i < len(lines) and not lines[i].startswith("["):
            i += 1
        continue
    out.append(lines[i])
    i += 1
path.write_text("".join(out))
PY
for tree in "$base" "$PWD"; do
  (cd "$tree" && cargo build --release --locked -p memora-code --features partial-bench --example matrix_replay)
done
```

单独启动服务，以下为 macOS 参数。Docker CPU 改用上述 CPU 参数，去掉 `--kv-unified-per-slot 8192`。Linux 需要编译 Linux 目标，并把冻结库及干净的 Pero 副本挂载到建库时相同的绝对路径，确保 Git 对读取用户可用。容器用 `--network container:matrix-model` 连接服务。

```sh
"$SERVER" --host 127.0.0.1 --port 18885 -m "$MODEL" --embedding --pooling last \
  --alias Qwen3-Embedding-0.6B-Q8_0 -c 8192 -b 8192 -ub 8192 -np 32 \
  --kv-unified --kv-unified-per-slot 8192 -ngl 99
```

在第一个终端中运行两对，交换先后顺序。比较脚本遇到缺题、顺序不符或有序响应摘要变化会失败。

```sh
replay_matrix() {
  MEMORA_INDEX_PROFILE=1 "$1/target/release/examples/matrix_replay" "$SNAP/index.sqlite" \
    > "$2.jsonl" 2> "$2.profile"
}
replay_matrix "$PWD" trial1
replay_matrix "$base" base1
replay_matrix "$base" base2
replay_matrix "$PWD" trial2
python3 eval/indexing/matrix.py --base base1.jsonl base2.jsonl --trial trial1.jsonl trial2.jsonl
grep -hE 'matrix\.(capacity|fallback|dot)' trial*.profile
```
