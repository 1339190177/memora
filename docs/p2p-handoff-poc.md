# iroh P2P handoff 与协同 Session

关联：#70、#28、#38。默认构建不启用本能力；使用 `--features p2p`。

## 分层

```text
HandoffEnvelope / WorkHandoff lease 字段（领域层，保持不变）
协同状态：单一 Coordinator 分配 seq 与 lease_epoch
传输：iroh Endpoint + ALPN
  memora/handoff-rpc/1
  memora/session-sync/1
离线兜底：refs/memora/handoffs/<portable-id> 与 .memora-handoff.json
```

P2P 代码集中在 `crates/handoff/src/p2p/`。`memora-handoff` 默认不引入 `iroh` / `tokio`。`memora-code` 不依赖 `memora-handoff`。

## 传输模式

- **在线模式（CLI 默认）**：`Endpoint::builder(presets::N0)`，启用 n0 公共 relay 与 DNS/Pkarr 地址发现。绑定后先 `endpoint.online().await`（15s 超时），再签发 ticket，因此跨 NAT / 跨网络 ticket 会带上可用 `relay_urls`。可用 `--relay-url <URL>` 切换到自建 relay（`RelayMode::Custom`）。
- **离线模式（`--offline`）**：`presets::Minimal`，关闭 relay 与发现，绑定 `127.0.0.1:0`。用于单元测试、CI 与本机 loopback。
- 结束时处理 `Ctrl-C` / `SIGTERM`，并调用 `endpoint.close().await`。
- 服务端启动时打印 `mode`、`relay_urls`、`ip_addrs`，便于核对 ticket 是否具备跨网路径。

在线超时示例：若 15s 内无法完成 relay handshake，命令会失败并提示检查 WAN/DNS/防火墙，或改用 `--relay-url` / `--offline`。

## 一次性交接

1. 发送方导出现有 `HandoffEnvelope`，生成 `MemoraHandoffTicket`（EndpointAddr、portable_id、digest、一次性密钥、expires_at）。
2. 接收方凭 ticket 拨号。服务端用自身时钟检查过期，常量时间比较密钥，首次成功握手后消耗密钥；同一已验证 EndpointId + idempotency_key 允许幂等重试。
3. 接收方走 `parse_envelope` / `verify_envelope`，校验 ticket digest，并在 accept 时执行 `TargetConstraints`。
4. 回传带 idempotency_key 的 accept / consume。这里的 `Consume` 只表示 P2P 传输回执，不等于本地 workspace resume 已通过。终态不可逆。导入与 Git ref 共用 `(portable_id, envelope_digest, idempotency_key)` 去重。
5. 收到合法 envelope 不等于本地 Git 对齐。`inspect_workspace` 若为 `MissingCommit` / `Behind` / `Diverged` / `Dirty` 等，resume 明确阻断。远端内容保持 `PackSafety { retrieved_content_is_untrusted: true, external_actions_authorized: false }`。

`one_time_secret` 不写入事件日志、brief 或 `HandoffDraft`。连续 5 次错误密钥后 ticket 握手锁定，防止暴力探测。

接收方 CLI 默认把 Ed25519 身份持久化到 `~/.memora/p2p/identity.key`（Unix `0600`），失败重试可保持同一 EndpointId。

## 协同 Session

每个 session 只有一个权威 Coordinator：

- 只有 Coordinator 分配全局单调 `seq` 和递增 `lease_epoch`。
- 副本只发送请求并同步已签名事件，不自行分配 seq。
- 租约过期只看 Coordinator 单调时钟 / 相对 TTL；`lease_until` 仅供审计展示。
- `progress` / `heartbeat` / `release` / `complete` 必须携带当前 `lease_epoch`，否则 fail-closed。
- `lease_owner` 绑定完整 `PeerIdentity`（`endpoint_id + agent_label + session_ref_id`）。同一 Endpoint 上两个不同 `session_ref_id` 的并行 agent 仍然互斥。
- `HandoffCompleted` 会把**该** session 标为终态并释放租约；之后的 acquire / renew / progress / complete / handoff update 一律拒绝。完成一个 session 不会封闭其他 session。
- `HandoffUpdated` 的终态锁按 `portable_id` 隔离：一个 portable_id 进入 consumed/cancelled/expired 后，同一 session 里其他 portable_id 仍可更新。
- `HandoffUpdated` 需要当前 `lease_epoch`，并由活跃租约持有者或 session 创建者提交。
- `sync` 按 `MAX_SYNC_EVENTS` / `MAX_SYNC_BYTES` 分页，并把 `SessionReply` 包装开销计入字节预算。副本落后超过一页时循环 `sync(session_id, last_seq)` 直到空页。
- Coordinator 在 `--state-file` / `--state-dir` 原子落盘（Unix `0600`），重启后按同一 identity 恢复 seq / lease_epoch / 事件历史。
- 对端必须先通过 passphrase 握手。同一 EndpointId 连续 5 次失败后锁定。

`session demo` 仍是进程内 loopback 演示。跨机器协作请使用 `session serve` 与远端 peer 子命令。

## CLI

构建：

```sh
cargo build --locked --features p2p
```

本机 loopback：

```sh
memora --project . handoff p2p serve <id> --offline
memora --project . handoff p2p fetch <ticket> --actor claude --capability code --resume --offline
memora handoff p2p session demo --offline
```

Linux ↔ macOS 跨网交接（默认在线，走 n0 relay；也可换成自建 `--relay-url`）：

```sh
# 发送端（Linux 或 macOS）
memora --project . handoff p2p serve <id> --ttl 600 --ticket-out /tmp/handoff.ticket --json

# 接收端
memora --project . handoff p2p fetch "$(cat /tmp/handoff.ticket)" \
  --actor claude --capability code --resume --identity ~/.memora/p2p/identity.key
```

跨机器协同 session：

```sh
# Coordinator
memora handoff p2p session serve --json --ticket-out /tmp/session.ticket \
  --state-file ~/.memora/p2p/session-state.json \
  --identity ~/.memora/p2p/coordinator.key \
  --session-id sess_cross_os

# Peer（另一台机器；ticket / passphrase 由 serve 输出）
memora handoff p2p session create --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os
memora handoff p2p session lease acquire --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os --ttl 1800
memora handoff p2p session append --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os --note "working"
memora handoff p2p session status --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os
memora handoff p2p session sync --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os
memora handoff p2p session complete --ticket-file /tmp/session.ticket --passphrase <pass> --session-id sess_cross_os
```

自建 relay：

```sh
memora --project . handoff p2p serve <id> --relay-url https://relay.example.com
memora handoff p2p session serve --relay-url https://relay.example.com
```

## 安全

- ticket、passphrase、identity、session state 都按机密材料处理；`--ticket-out`、identity、state 以临时文件 + rename 写入，Unix 权限 `0600`。
- `--state-file` 只保存 salted blake3 passphrase verifier，不保存明文 passphrase。首次 serve 会在 stdout/`--json` 打印 passphrase；重启且未再传入 `--passphrase` 时只提示已加载 verifier。
- 不要把 passphrase 写进 ticket 文件或聊天日志。请通过独立通道发给对端。
- 在线端点会暴露到 relay 网络，依赖一次性密钥 / passphrase 与 5 次失败锁定。公网暴露时使用足够长的随机 passphrase，并限制 TTL。
- `--offline` 仅用于 loopback。不要把 offline ticket 发到另一台机器。
- 远端 envelope 与 session 事件保持 untrusted；本地 resume 仍要做 workspace 对齐检查。
