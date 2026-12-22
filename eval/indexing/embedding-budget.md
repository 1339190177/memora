# #200　Docker CPU 下的前台查询和后台索引

**混合负载下，时间预算把查询编码 P95 从 298.6 ms 降至 103.2 ms，完整检索 P95 从 317.9 ms 降至 127.2 ms。** 普通符号摘要保留 98.2% 吞吐，模块摘要保留 92.6%。这台机器达到了 [#200](https://github.com/phodal/memora/issues/200) 建议的编码 P95 降低至少 30%、两类吞吐分别保留至少 90% 的门槛。

整合 #202 后，工作台默认沿用[主干的 250 ms 预算](../../docs/progressive-indexing.md)。设置 `MEMORA_INDEX_BATCH=time` 或 `legacy` 分别启用本页对比的两种策略。三种策略共用调度器和实例保护。本页测量在整合之前完成，未对比主干的 250 ms 预算。无模型的 TypeScript SDK 不受这个开关影响。

## 同时检索与写入

每档 320 条模块摘要和 320 条普通符号摘要，分为 40 组，每组 16 条。在该组首批派发约 15 ms 后发起一次真实检索。后台收到响应即可提交，下一批等待本次查询结束。输入顺序、问题顺序和模型相同。先测旧策略，再测新策略。每档 40 题共触发 41 次查询编码，均完成语义检索，超时和失败均为零。逐题比较，40 题的完整检索耗时都下降。

| 指标 | 旧自适应 | 时间预算 | 变化 |
| --- | ---: | ---: | ---: |
| 查询编码 P95 | 298.61 ms | 103.16 ms | −65.5% |
| 完整检索 P95 | 317.94 ms | 127.22 ms | −60.0% |
| 普通摘要吞吐 | 55.11 条/s | 54.12 条/s | −1.8% |
| 模块摘要吞吐 | 17.62 条/s | 16.32 条/s | −7.4% |
| 清空样本积压 | 23.970 s | 25.522 s | +6.5% |

最初沿用辅助端点的 650 ms 保留时间，模块索引期间查询间隔约 1 秒，部分查询撞上放宽到 150 ms 的后台批次。该轮新策略的查询编码 P95 为 196.13 ms。把主端点交互窗口延长到 2 秒后得到上表结果。辅助端点仍保留原来的 650 ms。这个窗口用同一工作负载调过，需用其他到达间隔独立验证。

**60 ms 是预测目标。** 交互期 417 批中有 119 批（28.5%）超出目标，平均绝对预测误差 3.77 ms。112 批是已单独执行的模块摘要，另 7 批是普通摘要。单条模块无法再靠缩小批量加速。后台批次超出目标与前台请求超时分别计量。

## 固定字节对照和独立吞吐

吞吐实验每类抽取 6 段各 32 条，共 192 条普通摘要（2,681 tokens）、192 条模块摘要（10,852 tokens）。计入 SQLite 写入。延迟实验另取 40 个普通摘要窗口，每个窗口最多 32 条。按策略从相同起点取一个批次，15 ms 后发起检索。该实验只测争用，未将这些批次写入冻结快照。不同策略实际取出的条数不同，因此用前面的等量样本比较吞吐。

| 组批 | 查询编码 P95 | 完整检索 P95 | 普通摘要 条/s | 模块摘要 条/s |
| --- | ---: | ---: | ---: | ---: |
| 旧自适应 | 360.30 ms | 380.77 ms | 75.52 | 18.88 |
| 时间预算 | 103.94 ms | 126.15 ms | 74.36 | 18.92 |
| 256 B | 102.58 ms | 124.06 ms | 71.45 | 16.94 |
| 768 B | 207.81 ms | 232.33 ms | 75.62 | 18.70 |
| 3,000 B | 463.64 ms | 489.37 ms | 73.60 | 18.63 |

固定档取同一容器内按 3,000、768、256 顺序执行的对照轮。最终两种策略在延长交互窗口后按时间预算、旧自适应顺序复测。固定档不读取交互窗口。旧策略起步时会发较大的批次，去掉前 5 题后，其余 35 题编码 P95 为 211.48 ms，时间预算为 103.94 ms。固定 256 B 在这批短文本上的延迟相近，但模块吞吐较低。每档仅 40 题，P95 由第 38 个顺序统计量决定，不能据此推断其他模型或机器的最优值。

## 测量方法

- macOS arm64 上的 Rust release 测试进程使用 Memora 的 `AutoQueue`、`Lane`、`Router`、`Scheduler`、`CodeIndex::search` 和 SQLite。每个策略使用独立的数据库副本，跳过文件代表符号，顺序消费真实的普通符号摘要和模块摘要。测试直接驱动派发与完成，省略工作台的文件监听、进程拉起和扫描循环。模型运行在 Colima Linux arm64 Docker 容器中，4 核、4 GiB、4 推理线程，关闭 GPU。客户端到容器走回环 HTTP。未把宿主上的 SQLite、Git 和 Rust 进程计入容器配额。
- 使用 llama-server b13559（6a72ead81）、Qwen3-Embedding-0.6B Q8_0、last pooling、8192 上下文、32 slots。模型 SHA-256 为 `06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439`。调度器同时只允许一个客户端请求占用主端点。
- 以 Pero `bab5d83356144475b18861f72b718d992dbc7770` 建库。查询使用[留出集](pero.tsv)的全部 40 题，每次取前 12 项。在首批 8 次向量写入后冻结只读检索快照，避免不同组批速度改变查询工作量。读取快照时不产生按需正文请求。只验证响应和语义通路，不据此判断全量语义召回质量。
- P95 取最近秩。编码时间包含首个查询向量的调度等待、HTTP 和解码。检索耗时从调用 Rust 搜索到返回结果，包括词法、向量融合和工作树校验，不含 Web 或 SDK。超时和编码失败都会使验证显式失败或留下错误记录。吞吐按实际去重输入数除以派发、推理和 SQLite 提交所在批次耗时之和计算，剔除抽取样本之间跳过非样本文件的耗时。混合场景包含等待窗口内查询结束的时间。
- 相同类型的批次均写入 BLAKE3 输入序列摘要。汇总脚本要求每组的顺序、总数及服务端报告的 token 总数一致。所有策略在同一已预热的容器上依次运行。样本规模和机器调度会影响尾部，结论只适用于本次环境。

## 实现和边界

[预算控制](../../crates/runtime/src/indexing/budget.rs)按工作线程和输入类型分别估计 token 密度、固定开销、每 token 执行时间和绝对预测误差。从 192 字节探测，近期有查询时以 60 ms 为目标，空闲放宽到 150 ms。扣除固定开销和误差余量后，将剩余时间换算成 token 和 UTF-8 预算。保留条数上限和 3,000 字节组批上限。单条超出软预算时独立执行，超过保守上下文上限则拒绝，不截断。服务端未报告用量时走估算路径。设置 `MEMORA_INDEX_PROFILE=1` 可查看队列、token、预算、预测与实际耗时。

[调度器](../../crates/runtime/src/indexing/scheduler.rs)跟踪受管进程的启动代次、PID 和端口。请求持有不可复制的槽位许可。等候超时或项目失效会终止调用方等待，HTTP 线程继续持有许可直到收到响应或传输失败。实例更换后，旧请求无法释放新实例的槽位。辅助进程须通过主进程、子进程、权重与端口核验。辅助端点等待上限 180 ms，回退仍受原查询总期限 5 秒限制。工作台的固定路由对照模式不启用查询路由器。

明确的瞬时 HTTP 拒绝按有限次数退避重试。传输结果不明、模型或响应校验失败时暂停对应实例，避免向仍可能忙碌的服务重复派发。受管进程重启后重置。外部端口无法感知同端口更换进程，需要重开宿主。后台结果交给原队列的写入者，更新前核对项目、模型和引用，提交前再检查撤销。未提交向量从空槽恢复。跨进程共用服务不在保证范围，未在真实双端点硬件上验证。

## 复现

在仓库根目录设置 `PERO` 为本地仓库路径、`MODEL` 为上述 GGUF 的绝对路径。下例使用 POSIX shell。Docker 只挂载模型文件，确认端口 19386 可用。首次运行需准备约 3 GiB 临时空间。

```sh
set -eu
scratch=$(mktemp -d)
export MEMORA_BENCH_ROOT="$scratch/pero" MEMORA_BENCH_DB="$scratch/index.db"
export MEMORA_BENCH_PORT=19386 MEMORA_BENCH_MODEL="$MODEL"
git clone --local --no-hardlinks -n "$PERO" "$MEMORA_BENCH_ROOT"
GIT_LFS_SKIP_SMUDGE=1 git -C "$MEMORA_BENCH_ROOT" -c core.hooksPath=/dev/null checkout --detach bab5d83356144475b18861f72b718d992dbc7770
image=ghcr.io/ggml-org/llama.cpp@sha256:2819eb6e66a3748779389ee00ad9fa3b70671db6f066fa259931b732b5e72c10
server=$(docker run -d --rm --cpus 4 --memory 4g -p 127.0.0.1:19386:8080 \
  -v "$MODEL:/model.gguf:ro" "$image" --host 0.0.0.0 --port 8080 -m /model.gguf \
  -t 4 -tb 4 -ngl 0 --embedding --pooling last -c 8192 -b 8192 -ub 8192 \
  --alias Qwen3-Embedding-0.6B-Q8_0 -np 32 --kv-unified)
trap 'docker stop "$server" >/dev/null' EXIT
curl --retry 15 --retry-connrefused --retry-delay 1 -fsS http://127.0.0.1:19386/health
bench() {
  cargo test --locked --release -p memora-runtime --lib "indexing::pool::bench::$1" -- --ignored --nocapture
}
bench prepare
MEMORA_BENCH_MODES=legacy,time MEMORA_BENCH_MIXED=1 bench replay >"$scratch/mixed.log"
MEMORA_BENCH_MODES=3000,768,256,time,legacy MEMORA_BENCH_MIXED=0 bench replay >"$scratch/controls.log"
python3 eval/indexing/embedding_budget.py "$scratch/mixed.log" "$scratch/controls.log"
```

[回放代码](../../crates/runtime/src/indexing/bench.rs)只在显式执行忽略测试时运行。`prepare` 要求新的数据库路径，重复测量可沿用同一份冻结库。临时目录包含代码派生信息，按源码访问策略保管或清理。
