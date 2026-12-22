# 渐进就绪消融计划

本页只规定怎么比。它不包含本次变更测到的吞吐或召回。issue [#27](https://github.com/phodal/memora/issues/27) 的复现约定和报告格式仍然适用：[配对脚本](shared/reproduce.sh)、原 60 题、既有 40 题、文件 Top 1/5、精确符号 Top 12。精确符号同时匹配路径、末级名称和定义起始行。P50 取中位数，P95 取排序后第 ⌈0.95n⌉ 项。只用开发集选参数，冻结后再增加未参与调参的留出题。既有 40 题已经被多次观察过，不能再拿来调阈值。

每轮只改一个变量。基线和候选锁定同一个 main，在同一台机器、同一份 Pero 副本、同一权重和同一线程数上交替运行。记录提交、模型、线程、设备、缓存是否清空、默认开关、运行顺序和样本量。原始日志留在本地。

状态里要同时记下第一次词项命中、第一次结构命中、第一次混合命中、`search_ready` 变为真、以及 `readiness=summary_index_complete` 的时间。查询时读 `readiness`、`schedule.queue` 和实际覆盖率。`phase=ready` 且 `background=true` 只表示交互搜索已打开。

## A. 打开搜索的阶段

只改 `MEMORA_INDEX_READY_STAGE`。

| 配置 | 值 |
| --- | --- |
| 回退 | `summary_complete` |
| 默认 | `file_coverage` |
| 对照 | `module_coverage` |

报告从空库到词项、结构、混合、`search_ready` 和摘要写完的时间。在 `search_ready` 刚打开时，以及摘要写完后，各跑原 60 题和既有 40 题。列出文件 Top 1/5 和符号 Top 12 的命中数与分母，并写出新增和丢失的题号。正文策略、批次预算和排序都不改。

## B. 完整构建的时间阈值

只改 `MEMORA_INDEX_FAST_COMPLETE_SECS`，阶段保持 `file_coverage`。比较 `60`、`300` 和 `100000`。`100000` 应使 `schedule.mode` 保持 `fast_full`。记录文件覆盖时的 `tail_eta_seconds`、当时的 `items_per_sec` 和 `tokens_per_sec`，以及最终 `mode`。在 GPU 和纯 CPU 上各做一轮，确认切换来自估计时间，而不是来自是否检测到 GPU。

## C. 批次预算

只改 `MEMORA_INDEX_BATCH_BUDGET_MS`。比较 `100`、`250` 和 `800`。报告无查询冷启动的 items/s、tokens/s、`overhead_ms`，以及持续查询时的首屏和最终 P50/P95。短符号和模块摘要分开看批大小。预算应限制在途批次，而不是等一批跑完再缩小下一轮。

## D. 前台让出

在索引过程中按 [#27](https://github.com/phodal/memora/issues/27) 的 260 ms 间隔发查询。比较默认 250 ms 预算和 C 中较慢的预算。记录 `dispatch_paused`、`foreground_wait_ms`、`query_wait_ms`、`reserve_denials`，以及查询 P95。暂停必须发生在派出批次之前。已经在途的一批可以跑完。

## E. 尾部顺序

文件覆盖之后才允许改变剩余符号的顺序。比较三种尾部：扫描顺序、只把查询命中的文件提前、以及默认的查询命中、中心性、生成路径靠后。在文件覆盖刚完成时，和符号尾部完成约一半时，各评一次冻结快照。不要用这批评测题去调整分带规则。

## F. 设备形态

保持 A 的默认阶段和 B 的 300 秒。分别跑：单进程 CPU、单进程 GPU、以及 macOS 上的主服务加 CPU 辅助。报告文件覆盖时的 `mode`、`eta_seconds` 和 `tail_eta_seconds`。辅助通道失败或查询后的 650 ms 保留应只影响 `cpu_reserved` 和 `reserve_denials`，不应把主服务的批次暂停掉。

## 报告

沿用 [#27](https://github.com/phodal/memora/issues/27) 的表：执行环境、启动与复用、查询、质量、决策。质量分列原 60 题和既有 40 题。决策写明原值、相对变化、已知退化和回退变量。只有微基准变快、召回或尾延迟变差时，保持当前默认值，不要把单次冷启动的 P95 当成稳定尾延迟。
