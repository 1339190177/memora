# iroh P2P handoff 与协同 Session POC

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

## 一次性交接

1. 发送方导出现有 `HandoffEnvelope`，生成 `MemoraHandoffTicket`（EndpointAddr、portable_id、digest、一次性密钥、expires_at）。
2. 接收方凭 ticket 拨号。服务端用自身时钟检查过期，常量时间比较密钥，首次成功握手后消耗密钥；同一已验证 EndpointId + idempotency_key 允许幂等重试。
3. 接收方走 `parse_envelope` / `verify_envelope`，校验 ticket digest，并在 accept 时执行 `TargetConstraints`。
4. 回传带 idempotency_key 的 accept / consume。终态不可逆。导入与 Git ref 共用 `(portable_id, envelope_digest, idempotency_key)` 去重。
5. 收到合法 envelope 不等于本地 Git 对齐。`inspect_workspace` 若为 `MissingCommit` / `Diverged` / `Dirty` 等，resume 明确阻断。远端内容保持 `PackSafety { retrieved_content_is_untrusted: true, external_actions_authorized: false }`。

`one_time_secret` 不写入事件日志、brief 或 `HandoffDraft`。

## 协同 Session

每个 session 只有一个权威 Coordinator：

- 只有 Coordinator 分配全局单调 `seq` 和递增 `lease_epoch`。
- 副本只发送请求并同步已签名事件，不自行分配 seq。
- 租约过期只看 Coordinator 单调时钟 / 相对 TTL；`lease_until` 仅供审计展示。
- `progress` / `heartbeat` / `release` / `complete` 必须携带当前 `lease_epoch`，否则 fail-closed。
- `lease_owner` 绑定已验证 `EndpointId` 以及 `agent_label`、`session_ref_id`。两个都叫 `codex` 但 EndpointId 不同的节点互斥。

## CLI

```sh
cargo build --locked --features p2p
memora handoff p2p serve <id>
memora handoff p2p fetch <ticket> --actor claude --capability code --resume
memora handoff p2p session demo
```

测试与 `--offline` 场景关闭公共 relay 与地址发现，绑定 `127.0.0.1:0`，并在结束时 `endpoint.close().await`。
