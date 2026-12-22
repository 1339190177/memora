# #200　SDK 词法就绪与主端点调度

[Issue #200](https://github.com/phodal/memora/issues/200) 的第一批实现。SDK 只在本地建立代码索引，工作台独立使用模型。两条路径分别验证。

## 无模型 Docker

Pero `bab5d83356144475b18861f72b718d992dbc7770`，Memora 基线 `556fe52e276d331914d6a55f04ca7b19c8efa93b`，两边均使用 release 原生引擎。Colima Linux arm64、Node 24 Bookworm、4 vCPU、4 GiB 容器、禁用网络。Git 工作树从 Docker 只读卷挂到 `/src`，缓存另挂本地可写卷。查询 `AppChatScope`，每次断言第一项是 `crates/pero-contracts/src/app_chat.rs`。

| 路径 | open 用时 | 从 open 开始至可查 | 首查本身 | 从 open 开始至正确命中 | 随后 10 次串行 P95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 主分支内存，直接查 | 10.5 ms | 未单独测量 | 17,891 ms | 17,902 ms | 125.1 ms |
| 本分支内存，直接查 | 5.8 ms | 未单独测量 | 14,112 ms | 14,118 ms | 125.2 ms |
| 本分支持久卷，首次 prepare | 12.2 ms | 20,552.5 ms | 145.1 ms | 20,697.6 ms | 117.6 ms |
| 同卷关闭并重开，重新验证 | 7.8 ms | 137.4 ms | 146.6 ms | 284.1 ms | 115.5 ms |

每行取一次运行，使用最近秩 P95。持久卷首次构建从 Node 进程启动至可查为 20,570.1 ms，至首次正确命中为 20,715.1 ms。建库期间观测到 198 次刷新状态，状态请求最长 6.3 ms。初建解析 4,554 个文件，重开复用 5,334 条文件记录（含文档和清单），重开和预热后首查均为零新增解析。两次预热后首查均在对应热查询 P95 的两倍内。首次持久化的总等待比内存路径长。此处没有测量原生 Linux 主机、macOS 绑定挂载、模型推理或并发查询 P95。

首轮试验发现即使没有新增解析，预热后首查仍花费 4,018 ms。SDK 原先调用通用任务路径，计算最近 32 次提交摘要再丢弃。改为仅构建本地工作树计划，保留需要历史的调用方。另一次故障注入在扫描 246 个文件时强杀原生进程，重开后又在扫描期间取消，观察到 `not_ready` 和 `cancelled`，重试成功命中。恢复粒度为已提交的 SQLite 事务，首次建库中断会重新执行未提交的整次刷新。

### 复现

按 [SDK 本地构建说明](../../sdk/README.md#develop-locally) 准备同一提交的 SDK 和目标 Linux 架构原生包。性能测试用 `cargo build --release --locked -p memora-code --bin memora-context`。从仓库根目录执行下列命令，`PERO_VOLUME` 指向已准备好的 Docker 卷，卷根含完整 Git 工作树。使用全新缓存目录测首次构建。此例假设已准备 Linux arm64 原生包。

```sh
bench=$(mktemp -d)
native="$bench/node_modules/@phodal/memora-sdk-linux-arm64"
mkdir -p "$native"
cp -R sdk/context/dist sdk/context/package.json "$bench/"
cp sdk/native/linux-arm64/package.json sdk/native/linux-arm64/memora-context "$native/"
cp sdk/test/readiness.mjs sdk/test/replay.mjs eval/indexing/pero.tsv "$bench/"
cache=$(docker volume create)
docker run --rm --network none --cpus 4 --memory 4g \
  -v "${PERO_VOLUME:?}:/src:ro" -v "$cache:/cache" -v "$bench:/bench:ro" \
  node:24-bookworm sh -ec '
    git config --global --add safe.directory /src
    node /bench/readiness.mjs /src /cache/index AppChatScope crates/pero-contracts/src/app_chat.rs
    node /bench/replay.mjs /src /bench/pero.tsv /cache/index
  '
```

[就绪探针](../../sdk/test/readiness.mjs) 单独报告各阶段时间和目标是否达成。探针在首次预热期间轮询同一会话。部署服务使用 [SDK 示例](../../docs/context-engine-sdk-typescript.md) 里的轻量状态检查，避免每次探针启动新进程。测试结束后按源码保留策略清理缓存卷和临时目录。

### 词法结果兼容性

[回放脚本](../../sdk/test/replay.mjs) 对 [40 道留出题](pero.tsv) 逐题调用 `search({ query, limit: 12 })`，按文件首次出现去重，排名 0 表示窗口内未命中。基线使用相同根路径和脚本，省略最后的缓存参数。每次先用同一个符号热身。去除随机句柄与新增的本地 generation 后，对剩余完整 JSON 按原顺序计算摘要。40/40 题摘要相同，Top 5 新增和丢失均为 0。单轮串行时间仅供定位问题。

| 路径 | Top 1 | Top 5 | Top 10 | 窗口内 MRR | P50 / P95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 基线内存 | 17 | 23 | 23 | 0.492 | 159 / 224 ms |
| 持久卷重开 | 17 | 23 | 23 | 0.492 | 143 / 205 ms |

这是无模型 SDK 的路径对照。CLI 的候选窗口和语义配置不同，部分向量索引仍需独立冻结回放。

## 工作台主端点

[Scheduler](../../crates/runtime/src/indexing/scheduler.rs) 在同一工作台切换项目时保留主端点的占用记录。默认自适应路由下，查询按截止时间排序，同期限先进先出，最多 32 个等待者。排队消耗现有 5 秒编码预算。后台从 AutoQueue 取出输入后复核前台需求和项目状态，未获许可的批次退回队列。HTTP 工作线程归还许可，SQLite 提交无需持有许可。

`cargo test -p memora-runtime --lib indexing::scheduler` 验证排队超时、前台优先、跨项目在途保护和可控回环端点 503 后恢复。后续的实例隔离、辅助端点调度和时间预算组批见 [Docker CPU 压测与复现](embedding-budget.md)。

实现参考了本地克隆的 [clangd 缓存装载与过期检查](https://github.com/llvm/llvm-project/blob/64c41754d504403311cc333e8aa322736fb3e8c3/clang-tools-extra/clangd/index/Background.cpp#L355-L406) 和 Hugging Face TEI 的[请求许可](https://github.com/huggingface/text-embeddings-inference/blob/e5bae877d23aa17f2f5d44717efb0a7c72e7de44/core/src/infer.rs#L99-L118)、[组批时重新检查请求](https://github.com/huggingface/text-embeddings-inference/blob/e5bae877d23aa17f2f5d44717efb0a7c72e7de44/core/src/queue.rs#L144-L183)。Memora 继续使用自己的 Git 可见性检查、事务和 AutoQueue。
