# Memora

A local-first memory center for coding agents. One Rust crate, a review CLI and a project-bound MCP server.

Memora 从本机已有的 Agent 会话、记忆和规则中查找经验。你可以选中几条记录，写出一句可复用的结论，审核后让其他 Agent 读到它。整个过程无需模型服务或网络。

**当前是可运行的原型。** 支持 Codex、Claude Code、Cursor、Qoder、Pi、OpenCode 的部分本地格式。SQLite 存放记忆、来源、审核和游标。FTS5 索引可以重建。见 [架构与边界](docs/architecture.md) 和 [九个参考项目的源码对比](docs/references.md)。

## 两分钟试用

使用 Rust 2024 工具链。在仓库根目录执行。下面的例子生成临时项目和合成规则，不读取日常使用的 Agent 目录。

```sh
cargo build --locked
demo=$(mktemp -d)
mkdir -p "$demo/project" "$demo/home"
printf '%s\n' 'Run cargo test before release' > "$demo/project/AGENTS.md"
demo_memora() {
  target/debug/memora --project "$demo/project" --home "$demo/home" "$@"
}
demo_memora scan
demo_memora search cargo
demo_memora recall cargo
summary=$(demo_memora distill 'Before release, run cargo test' 1)
demo_memora explain "$summary"
demo_memora review "$summary" approve
demo_memora recall cargo --budget 200
demo_memora review "$summary" revoke
demo_memora recall cargo
```

第一个和最后一个 `recall` 的 `selected` 都应为空。中间一次只返回你审核的摘要。`1` 是此空库首次导入的记录 ID。

## 接入自己的项目

```sh
cargo install --path . --locked
memora --project . discover
memora --project . scan
memora --project . sources
memora --project . search "构建"
memora --project . inbox --limit 5
```

- `discover` 列出来源，可能读取首行确认归属。`scan --archives` 额外读取 Codex 归档与压缩文件。`watch --seconds 60` 在前台轮询，退出即停止。
- `search` 是个人历史检索，包含待审和历史版本。`search --active` 与 `recall` 只取当前已批准项。`explain ID` 在本地展示原始路径、位置、审计及版本关系。
- `distill "结论" ID1 ID2` 从导入记录创建摘要。`store "结论" --kind decision --topic storage.engine` 提交独立候选，`--replaces ID` 指明替代目标。`--valid-until` 使用 Unix 秒。
- `review ID approve` 批准整条正文，`reject` 拒绝候选，`revoke` 撤回已批准项。优先审核简短摘要。`reindex` 由全库的正文重建检索索引。

## 本地工作台

先在同一个项目目录运行 `memora scan`。然后选择一个入口。下面的命令在 Memora 仓库根目录执行，使用相同项目和默认数据库。

```sh
cargo run --locked -- --project /path/to/project web
cargo run --manifest-path desktop/Cargo.toml -- --project /path/to/project
```

- 浏览器入口只监听 `127.0.0.1`，启动后在终端输出带临时访问密钥的链接。请勿转发或截图。停止进程后链接失效。
- 桌面入口为独立的 GPUI Kit 0.11 应用，在 macOS 上使用本地 WebView。点击标题栏的「在浏览器中打开」可访问同一服务，关闭桌面窗口也会停止该服务。桌面包首次构建会解析自己的依赖锁。
- **Review Inbox** 支持全文搜索、类型和 Agent 筛选。选中记忆后展开证据、查看历史，按需采纳、拒绝或撤回。用「多选」跨页选取原始观察，合并提炼成单独的候选。用 `/` 聚焦搜索框，方向键切换记录。
- **Context Lab** 输入任务或检索词，设定 UTF-8 字节预算。实际结果与 `memory.recall` 共用规则。勾选待审记录可以模拟它们参与排序时的输出。试算只影响预览，不会写入审核记录。点击命中项可回到审核详情。
- 两个入口都支持 `--db` 选择私有数据库。工作台不主动扫描磁盘。需要增量采集时在另一个终端运行同项目、同数据库的 `memora watch`，然后刷新工作台。

## MCP 与库接入

给各客户端配置相同的绝对项目目录、相同的本地数据库和不同的 `--agent` 标签。stdio 进程不会主动扫描。示例参数用实际绝对路径替换。

```json
{
  "mcpServers": {
    "memora": {
      "command": "memora",
      "args": ["--project", "/path/to/project", "mcp", "--agent", "editor"]
    }
  }
}
```

Rust 消费方可用 `cargo add memora --path ../memora --no-default-features` 跳过 CLI 与 MCP 依赖。`Center::open(db_path, project_dir)` 绑定项目。调用时传入 Unix 秒，示例见 [生命周期测试](tests/lifecycle.rs)。

## 隐私

- 数据库默认位于 `~/.local/share/memora/center.sqlite3`。可用全局参数 `--db` 指向其他私有目录。库包含明文历史、路径和 FTS 索引。不要放入代码仓库、云同步盘或公开 CI。
- Memora 不向外部服务上传记忆，也不改写原始 Agent 文件。MCP 客户端可能把**已批准的正文**发往其模型服务。审核时检查正文里的路径、账号及其他敏感信息。内置字符串过滤只覆盖部分常见凭据。
- 撤销、替代和来源下线只影响后续可见性。历史和审计仍保留。需销毁测试数据时，先退出相关进程，再删除专用测试目录。
- 面向单机可信用户。具有本机文件或 Shell 权限的进程仍能读数据库或运行 CLI。项目过滤与 Agent 标签不能提供多租户鉴权。

## 验证

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --no-default-features
cargo build --locked
python3 scripts/check_mcp.py
```

测试仅使用临时合成数据。最后一个脚本启动两个本地 MCP 进程，在它们保持连接时执行审核、替代与撤销。
