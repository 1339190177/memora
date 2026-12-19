# Domain IR P0-P1 实现说明

这份实现把 Domain IR 定位为一层可审计的项目知识，而不是把模型输出直接当成事实。

## P0

- `NodeKind` 覆盖 Capability、Concept、Operation、Workflow、Rule、State、Effect、Component、Test。
- `Predicate` 覆盖实现、约束、状态迁移、调用、验证、守卫和效果关系。
- `Epistemic` 区分 observed、declared、intended、hypothesis。
- `EvidenceCard` 给模型一个闭集节点和证据范围。
- `validate` 检查未知 ID、未知关系、重复 claim、置信度越界和未知证据。
- `bind_candidate` 将候选绑定到带路径、符号、版本和摘要的 `EvidenceAnchor`，没有锚点的候选不能持久化。
- `ReviewStatus` 区分 Draft、Accepted、Rejected，只有 Accepted 文档可以进入 SQLite。

## P1

- `BehaviorCandidate` 表达操作、迁移、规则和效果。
- 迁移可以声明 `from_state`、`to_state` 和 `state_kind`。
- `state_kind=persisted` 与 `state_kind=derived` 分开存储，避免把 `Stale`、`Expired` 误当作显式操作。
- 行为可以绑定 guards、effects、implementation、verification 和 evidence。
- `KnowledgeStore` 使用 SQLite 存储节点、claim、行为、关系和证据锚点。
- 所有外键按 project 隔离，重复写入采用 upsert，行为读取会返回完整关联图。

## Memory Governance seed

`memora_knowledge::seed::memory_governance()` 提供一个人工审核的基准切片，覆盖以下事实。

- Pending → Active 需要当前 Topic Owner 与 `replaces` 一致。
- 替换批准会让旧版本 Superseded，并写入审计记录。
- Rejected 或 Revoked → Pending 需要 Brief Item 存在，并且互斥建议不能仍为 Active。
- 缺少 live evidence 或 support 的记录会进入派生 Stale 语义。
- Context retrieval 只应把有效的 Active 记录放入默认召回。

## 典型调用

```rust
let store = memora_knowledge::store::KnowledgeStore::new(
    service.store().connection(),
    service.store().project(),
)?;
let document = memora_knowledge::seed::memory_governance();
store.upsert_document(&document, Some(git_revision), now)?;
let behavior = store.get_behavior("behavior.approve.pending_active")?;
```

## 边界

当前实现没有自动 AST、SQL 或测试恢复，也没有把 Domain IR 接入默认 Context 排序。P2 应先增加 Domain IR 的只读召回和 Context Pack，再接入自动恢复。模型可以提出候选，但只有经过闭集校验并绑定证据后才能写入 SQLite。
