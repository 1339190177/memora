# Laya Code R2 本地重排

此服务仅供显式选择的 `memora code --rerank=laya` 和 `--rerank=gar` 使用。独立 Cargo 工作区隔离了 Candle 和 Metal 依赖。默认构建、应用启动、索引和普通查询均不下载或启动 R2。

在仓库根目录执行以下命令。首次运行需要下载模型与依赖，macOS 使用 Metal，其他平台省略 `--features metal` 使用 CPU。

```sh
cargo build --release --locked
cargo build --manifest-path tools/laya/Cargo.toml --release --features metal --locked
MODEL_DIR="$(python3 tools/laya/download.py)" &&
  tools/laya/target/release/memora-laya "$MODEL_DIR"
```

保持该终端运行，在另一个终端对已配置本机 embedding 的项目查询。

```sh
memora code "在哪里处理应用更新失败后的回滚？" --limit 12 --rerank=laya
memora code "Where does an interrupted update roll back?" --limit 12 --rerank=gar
```

服务默认监听 `127.0.0.1:18887`。可用第二个参数或 `MEMORA_LAYA_PORT` 改端口，并与工作台保存的 Laya 端口保持一致。问题和候选代码片段会发送到这个端口，请在可信本机确认端口由本服务占用。按 Ctrl+C 停止。客户端不使用代理或重定向。快照摘要用于核对返回结果与请求匹配，不能用于认证服务。端口不可用、响应不完整或超出 900 ms 推理预算时保留原排名。源码或 Git 可见性变化时拒绝返回失效结果。

- 模型来自 [tindang/laya-code 的固定 R2 版本](https://huggingface.co/tindang/laya-code/tree/831fa8321213ab66a8085d39f0014c5f9f8b5f91)。下载器校验固定清单及运行需要的五个数据文件，不执行远端 Python。权重和许可证保存在仓库外的 `~/.cache/memora/laya-code-r2/`。
- 推理使用 [laya-codex 的 laya-model](https://github.com/pilotspace/laya-codex/tree/39e9739baa3e699a3ddb9f374fff227cdfe4d624/crates/laya-model)，模型与引擎均采用 Apache-2.0。服务使用上游 Noul 问题模板，按路径、行号、代码拼接，每条截取前 128 个状态 token。
- [决策策略](../../crates/decision/src/lib.rs)以初排前 12 个候选为窗口。原排名分为 1 减去从零开始的名次除以窗口长度，与 R2 分数等权融合。最高分不足 0.1 时放弃改序。
- GAR 模式下，如果最高相关概率达到 0.75 且领先至少 0.25，就结束推理。否则在概率最高的三个种子之间轮流抽取调用和被调用符号，最多追加六条去重候选，再评分一次。新候选使用原窗口末位的排名分。没有新邻居时采用首轮结果。`--no-expand` 同时禁止这次扩展。这些条件属于实验配置，未做概率校准。
- 检查输出 `rerank` 中的 `steps`、`graph`、`outcome` 和 `model_ms`。本地模式不会自动回退到云端。可选的 [Jev 模式](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/routing.md)需要单独编译并显式启用。
