# 查询到达后的主通道批次限制

关联 [#200](https://github.com/phodal/memora/issues/200)。在同一构建里比较三种策略。`legacy` 是历史自适应基线，`scheduled` 对照 578e90a 的固定 250 ms 上限，`interactive` 在最近有查询时另外施加按输入类型校准的 60 ms 交互目标。前两个策略和新策略使用相同的路由器。

## 复现

按[混合负载说明](embedding-budget.md)准备干净的 Pero bab5d833、模型和冻结库。使用相同的 40 个查询窗口，每窗 16 个输入。普通摘要、模块各 320 条。每轮只改变顺序和查询到达偏移。运行前设置 MEMORA_BENCH_ROOT、MEMORA_BENCH_DB、MEMORA_BENCH_PORT、MEMORA_BENCH_MODEL。

- macOS M4 Max 上准备数据库后关闭外部服务，设置 MEMORA_LLAMA_SERVER 和 MEMORA_BENCH_DUAL=1。使用 b12973 托管的 Metal 主端点与 6 线程 CPU 辅助端点。后台固定走主端点，辅助端点可承接编码。
- Linux arm64 Colima 上让 release 测试进程、SQLite 和 llama-server b13559 共享一个 4 CPU、4 GiB 容器。关闭 GPU，固定 4 线程，使用同一 Qwen3-Embedding-0.6B Q8_0。不要设置 MEMORA_BENCH_DUAL。

```sh
export MEMORA_BENCH_MIXED=1
for modes in legacy,interactive,scheduled interactive,scheduled,legacy scheduled,legacy,interactive; do
  for offset in 15 65; do
    log="$modes-$offset.log"
    MEMORA_BENCH_MODES="$modes" MEMORA_BENCH_OFFSET_MS="$offset" \
      cargo test --release --locked -p memora-runtime --lib indexing::pool::bench::replay \
      -- --ignored --nocapture > "$log" || exit 1
    python3 eval/indexing/embedding_budget.py "$log" || exit 1
  done
done
```

每个条件合并三轮 120 次查询，P95 取最近秩。编码取每题首次调用，完整检索包含全部编码。吞吐按输入数除以窗口内批次累计耗时，含查询等待和提交。排空时间为两类批次累计耗时的每轮均值，不含窗口间跳过样本。CPU 辅助次数按全部编码调用统计。固定偏移回放只测混合负载，未模拟持续突发并发、辅助通道也在执行后台任务或启动扫描。

## 结果

每行合并三轮。延迟为毫秒，吞吐为条/秒，清空为秒。输入序列经两类 BLAKE3 摘要校验。

| 平台 | 到达偏移 | 策略 | 编码 P95 | 检索 P95 | 普通 | 模块 | 清空 | CPU 辅助 / 编码 | 编码较 legacy | 两类吞吐保留 |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| docker | 15 | legacy | 305.8 | 340.0 | 52.55 | 15.97 | 26.13 | 0/123 | — | — |
| docker | 15 | scheduled | 425.7 | 451.4 | 52.71 | 16.09 | 25.96 | 0/123 | +39.2% | 100.3% / 100.8% |
| docker | 15 | interactive | 192.3 | 215.2 | 48.16 | 14.85 | 28.19 | 0/123 | -37.1% | 91.6% / 93.0% |
| docker | 65 | legacy | 289.2 | 316.9 | 51.96 | 15.15 | 27.28 | 0/123 | — | — |
| docker | 65 | scheduled | 388.1 | 415.0 | 52.29 | 15.99 | 26.13 | 0/123 | +34.2% | 100.6% / 105.6% |
| docker | 65 | interactive | 183.8 | 209.0 | 46.45 | 14.10 | 29.58 | 0/123 | -36.4% | 89.4% / 93.1% |
| mac | 15 | legacy | 47.2 | 118.9 | 185.49 | 115.85 | 4.49 | 120/123 | — | — |
| mac | 15 | scheduled | 46.3 | 120.2 | 188.51 | 154.18 | 3.77 | 120/123 | -1.9% | 101.6% / 133.1% |
| mac | 15 | interactive | 46.4 | 115.3 | 175.29 | 116.73 | 4.57 | 117/123 | -1.7% | 94.5% / 100.8% |
| mac | 65 | legacy | 18.4 | 116.8 | 122.60 | 86.83 | 6.30 | 1/123 | — | — |
| mac | 65 | scheduled | 46.4 | 113.8 | 122.49 | 108.27 | 5.57 | 61/123 | +152.8% | 99.9% / 124.7% |
| mac | 65 | interactive | 20.2 | 117.7 | 116.39 | 87.68 | 6.40 | 3/123 | +10.1% | 94.9% / 101.0% |

## 部署结论

- Docker CPU 建议在交互负载下显式使用现有的 `time`。在 [#200 验收 B](https://github.com/phodal/memora/issues/200) 的另一轮配对实验中，15 / 65 ms 到达时，完整检索 P95 从 legacy 的 492.0 / 449.4 ms 降至 219.8 / 172.0 ms。普通吞吐保留 92.7% / 108.5%，模块保留 92.5% / 90.8%。样本排空多用 2.20 / 1.46 秒。单轮有波动，不能将不同轮次绝对值直接相减。
- macOS 继续使用默认 `scheduled`。65 ms 时编码等待虽增加，但完整检索 P95 为 113.8 ms，legacy 为 116.8 ms，模块吞吐增加 24.7%。15 ms 时完整检索增加约 1.3 ms，模块吞吐增加 33.1%。本次没有为编码单项切换策略。
- `interactive` 仅用于测试。主通道收到查询后 2 秒内按种类校准，目标取 60 ms 与配置值的较小值，保留原 token 和上下文上限。Docker 65 ms 时普通吞吐只保留 89.4%，macOS 缩短编码时间也未稳定缩短完整检索。没有增加生产开关或变更默认行为。数据采集时日志中的 scheduled / previous 对应表中 interactive / scheduled，复现命令采用表中名称。
