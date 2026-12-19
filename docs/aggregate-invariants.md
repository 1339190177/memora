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

## 约束适用范围复测

以[通用分类器](../crates/knowledge/src/boundaries/applicability.rs)复测上轮 78 个文件，随后用基于 `1f75e36` 的最新工作树再测。两组都得到 19 条候选、10 次差异命中和 6 个不同写入点。对照上轮冻结输出，支持、差异和待核实的事实 ID 保持一致。结果在采集完成后才与预期比对。开发时已见这三个模块，不能推算未知项目上的精度。

| 写入点 | 主体来源 | 作用对象及补偿证据 | 分类 |
|---|---|---|---|
| `release_expired_lease` | 混合。recover_due 传固定值，recover 转发参数 | 当前记录。状态与到期上界同时受限，版本加一，命中一行才用同一事务和记录键追加事件 | 可能合理 |
| `recover_due` | 配套事件使用固定值 | 循环中的记录。命中一行才追加事件，UPDATE 未见时钟上界 | 需复核 |
| `decide` | 直接调用点同时存在固定值和参数 | 对状态机结果做条件判断，由同一接收者取出 m.replaces 绑定到 old，旧记录写入和配套插入都用 old，主记录写入用 id | 可能合理 |
| `publish_brief` | 未识别 | 限定两个键 id 和 peer，且只填充空字段 | 可能合理 |
| `expire_due` | 未识别 | 批量过期。匹配相同的单记录转换，保留分区、状态和到期条件 | 可能合理 |
| `link_session_handoff` | 未识别 | 只写关联字段。状态未变，能否在终态改绑取决于业务规则 | 需复核 |

按差异次数计，6 次可能合理，4 次需复核，0 次判为疑似绕过。按写入位置去重则为 4、2、0。没有自动豁免任何差异。正常的 3 处向量 UPDATE 没有偏离行数检查，故 Code Index 在本表没有条目。

### 人工复核与运行验证

- `recover_due` 先选出过期 ID，再逐条更新。样本中未见其他 UPDATE 改写 expires_at。若允许延期，需重点检查选取和更新之间的变化。静态分析未证明存在可达的并发问题。
- 在独立内存 SQLite 库通过真实 Rust API 创建两个工作项和一条交接，关联 A，取消交接，再调用 `link_session_handoff` 关联 B。读取结果确认关联从 A 变为 B，状态仍为 cancelled。当前仓库未找到该方法的生产调用点。可复现的是存储层行为，尚无证据表明外部 Agent 可触发或有禁止这种改绑的明确策略。

### 反向对照

- 在额外副本注入 3 条直写，三处均至少触发一条疑似绕过。8 个差异中 7 个为疑似绕过，1 个需复核。强制改状态未更新版本字段，单独看缺失版本等值条件仍需复核。
- 另一个副本将关联更新的目标从 old 换成 id，并去掉释放租约时的时间上界。两个位置都转为疑似绕过，其中行数检查仍需单独复核。以上变体只参与解析。
- [独立测试](../tests/domain_discovery.rs)另用包裹和票据模型改变记录键、时钟、分区条件、事务和配套写入。冻结输入替换 107 个标识符，最新工作树替换 115 个，约束、分类与主体来源对照均通过。换名覆盖表、类型和目录，保留了角色及时钟命名线索。
