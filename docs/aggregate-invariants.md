# 从写入路径发现聚合不变量

沿用[上一轮边界实验](domain-boundaries.md)的 78 个输入文件，把 Handoff、Memory 和 Code Index 放在同一个临时 Git 项目中。以独立数据库运行一次 `knowledge discover`，不提供模块范围、模型、预期规则或分组。以下行号对应冻结输入。[提取方法与复测命令](../crates/knowledge/README.md#聚合不变量)

首轮得到 13 条候选，Code Index 没有命中。检查结果后按写入动词拆分事务，增加写前检查、行数检查和跨表同字段比较。复测得到 **19 条候选**，其中 15 条关联到两个推测的聚合根，3 条来自普通表，1 条来自跨表更新。7 条候选包含差异，10 次命中去重后涉及 6 个实际写入点。开发者已经看过源码，调过提取器的复测不能用来估算新项目准确率。

## 优先复核的六个写入点

| 写入位置 | 自动识别的差异 | 人工回查 |
|---|---|---|
| [WorkStore::recover_due](../crates/handoff/src/work.rs#L940) | 未见写前版本检查和 SQL 旧版本条件，仅在更新一行时走成功分支 | 先选出已到期 ID，再逐个开启事务，仅复查项目、ID 和可过期状态。没有再次判断 expires_at。当前未见其他 UPDATE 修改这个字段。若允许延期，应验证选中后延期的情形 |
| [WorkStore::release_expired_lease](../crates/handoff/src/work.rs#L969) | 同上 | 释放租约时重新校验 accepted 和 lease_until，续租使条件失效时可更新零行。两个恢复路径均在更新成功后才追加事件 |
| [decide](../crates/memory/src/store.rs#L450) | 直接写入 superseded，未使用状态机返回值 | 新记忆获准激活且存在 replaces 时，写的是被替代的旧记录，并记录审计。当前记录仍使用 transition 结果。这里有另一种状态变更方式，未发现跳过人工审核的证据 |
| [MemoryStore::publish_brief](../crates/memory/src/reflection.rs#L523) | 缺少单 ID 等值条件 | 同时设置两个备选项的 topic，使用 id IN (?,?) 且要求 topic 为空 |
| [HandoffStore::expire_due](../crates/handoff/src/store.rs#L368) | 缺少单 ID 等值条件 | 批量处理同项目已到期的 open 或 accepted 会话 |
| [WorkStore::link_session_handoff](../crates/handoff/src/work.rs#L632) | 缺少状态条件 | 只改 work_item_id。需由维护者确认终态会话是否允许重新关联工作项 |

差异描述的是对特定检查或写法的偏离。两个系统恢复路径各偏离三项，另外四个位置各偏离一项。没有凭这些差异修改产品行为。

## 自动识别的约束

以下计数按支持 / 差异 / 待核实排列。SQL 规则按直接写入位置计，跨函数检查按入口路径计，事务规则对已解析事务去重。不同候选的样本可能重叠。

| 目标 | 候选 | 计数（每条） |
|---|---|---|
| handoff | 项目等值、ID 等值、状态受限、版本加一 | 8 / 0 / 0 |
| handoff | require_version、WHERE 版本等值、行数不为一时报错 | 6 / 2 / 0 |
| handoff | require_version 与版本等值条件配对 | 6 / 0 / 0 |
| handoff | require_lease_owner 与所有者等值条件配对 | 2 / 0 / 2 |
| handoff | UPDATE 事务伴随 handoff_event | 6 / 0 / 2 |
| memory | ID 等值 | 8 / 1 / 0 |
| memory | state 写入引用 Memory::transition 校验结果 | 1 / 1 / 0 |
| memory | UPDATE 事务伴随 audit | 3 / 0 / 2 |
| memory | INSERT 事务伴随 audit、伴随 terms | 4 / 0 / 2 |
| session_handoff | 项目等值 | 6 / 0 / 0 |
| session_handoff | ID 等值、状态受限 | 5 / 1 / 0 |
| code_chunk、code_module、code_vector | 更新 vector 后要求恰好命中一行 | 3 / 0 / 0 |

### Handoff

从 WHERE 筛选和 SET 字面量可还原 `prepared → accepted`、`accepted → completed`、`prepared 或 accepted → cancelled 或 expired`、`accepted → prepared`。最后一条来自租约释放。renew 和 refresh 只检查状态，transition_prepared 的目标来自参数，未猜测目标值。

complete、renew 同时检查租约所有者并在 SQL 限定所有者。cancel、refresh 在 accepted 分支才检查所有者，SQL 有版本与状态条件，未重复限定所有者。两者按条件检查列为待核实。两个恢复路径的配套事件也留在待核实组，静态分析分别遇到了循环中的事务和条件写入。

### Memory

[状态机](../crates/memory/src/domain.rs)中的待审通过、待审拒绝、激活撤回、拒绝或撤回后重开以及兜底拒绝都有事实依据。提取器将 `decide → Memory::transition` 与 `SET state=?` 对应的 `name(next)` 关联。review、adopt、revise 是潜在入口，路径存在不保证每种操作都能进入替代分支。[竞争修订测试](../tests/lifecycle.rs)还验证了旧记录失效、审计和召回。

### Code Index

[AutoQueue::commit](../crates/code/src/automatic.rs#L334) 更新 code_vector，[VectorQueue::step](../crates/code/src/vectors.rs#L250) 的两个分支更新 code_chunk 和 code_module。三处都要求命中一行。源码回查显示，各自还依赖输入引用与命名空间、文件摘要或模块摘要。提取器只归纳了共同的行数条件，未推断出统一的业务聚合。这项结果只覆盖已解析的 UPDATE，未覆盖插入、替换和动态 SQL。

## 对照与审核

- [三模块脚本](../scripts/check_domain_discovery.py)替换 107 个标识符后，对照支持、差异、待核实样本。使用临时库对两个聚合、一个上下文及三条约束做 CLI 与 stdio MCP 验证，覆盖待审隐藏、批准召回、交接快照、编辑证据后失效和撤销。
- 在冻结项目的另一个副本中额外放入三条语法样本。强制改交接状态触发 6 项差异，直接设置记忆状态触发 1 项，丢弃向量更新行数触发 1 项。样本只参与静态提取，未编译或运行，未计入上表。
- [独立回归用例](../tests/domain_discovery.rs)使用其他表名和函数名，覆盖写后才校验、错位绑定、入口重复、条件检查、行数转交和仅修改差异文件时撤回旧结论。仍需人工判断业务对象是否相同、分支能否到达、系统命令是否有独立权限及并发条件是否成立。
