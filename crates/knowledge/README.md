# Code → DDD 领域候选

在 Git 项目根目录预览。默认 CLI 先更新代码索引，分析已跟踪的 Rust 文件，包括已保存、尚未提交的修改。省略 `--scope` 会分析整个项目。目录名只用于过滤，新增模块无需配置名称或规则。

```sh
memora knowledge discover --scope crates/memory
memora knowledge discover --scope crates/handoff/src/work.rs
memora knowledge discover --scope crates/code --llm-port 18884 --limit 5
```

## 路径、读写矩阵和边界

`knowledge discover` 的 `architecture` 提供完整预览。跨模块分析时省略 `--scope`，指定范围会同时限制调用两端的符号。可用下列命令查看[三模块验证结果](../../docs/domain-boundaries.md)中的同类证据。

```sh
memora knowledge discover > /tmp/discovery.json
jq '.architecture.aggregates[] | {anchor,common_writes,entities,commands}' /tmp/discovery.json
jq '.architecture.contexts[] | {anchor,entities,external_reads}' /tmp/discovery.json
jq '.architecture | .paths as $p | .matrix.handoff_event.writes[] | {fact,transaction,path:$p[.path]}' /tmp/discovery.json
```

- `symbols` 记录稳定符号、路径、起始行和文件摘要。`paths` 从每个函数出发，保留到有事实的函数的路径，空 `steps` 表示直接证据。每一步的行列属于调用方。只遍历已解析、置信度至少 0.65 的非测试调用，排除启发式和仅凭名称唯一的连接。最多 4 跳，每个入口最多 255 次间接访问，全图 10 万次。递归、深度和预算截断见 `coverage`。一条静态路径不保证运行时可达。
- `matrix` 按 SQLite 表列出 `reads` 与 `writes`，目前覆盖静态单语句和显式 FROM、JOIN。用 `path` 查路径，用 `fact` 查操作内事实。一个 SQL 位置经不同入口到达会有多条记录。统计直接读写可仅取零跳路径。表名会合并同名物理表，未分辨不同数据库连接。
- `aggregates` 以事务中的多表写入为依据。通过同一词法区间中的事务开始和提交，以及简单标识符或引用实参到形参的逐跳传递关联写入。嵌套写入不用于推断共同写入。优先选在更多命令中率先写入的表作为根，同票按源码顺序。查看 `mutations` 逐项检查，`entities` 是并集，`common_writes` 是样本事务交集。事务也可能跨越真实聚合。
- `contexts` 按命令所属类型和主要写表连通分组，至少两个写操作才展示。共享的次要写表或只读依赖本身不触发合并。缺少无条件写入时会使用首个条件写入。类型同名、跨职责仓储或独立辅助函数可能导致误合并或拆分。代表类型或表名只用于定位。两类候选均保留其他写入口 `other_writers`、相关路径和外部读表 `external_reads`。
- `operations[].diagnostics` 保留提前返回、简单映射、机械检查、读取过滤等低优先级命中和降级原因。它们默认不进入新审核队列。相同版本已有的人工审核决定仍然保留。降级也可能隐藏有用的校验，复核时可同时查看两组结果。

## 聚合不变量

在同一次分析里比较不同写入路径。先看有差异的候选，再逐项检查写入对象和分支。参见[三模块验证报告](../../docs/aggregate-invariants.md)。

```sh
memora knowledge discover > /tmp/discovery.json
jq '.architecture.invariants[] | select(.exceptions | length > 0) |
    {tables, aggregate, statement, supports: (.supports | length), exceptions, unknown}' /tmp/discovery.json
memora knowledge build
memora knowledge query invariant --candidates --limit 50
memora knowledge inspect <id>
```

- `aggregate` 标明目标表是否已推为聚合根。普通表约束和跨表同字段约束也会单列。重复模式至少需要两个不同的支持函数，且支持样本多于差异样本。待核实样本不计票。
- `predicate`、`increment`、`affected_rows` 按直接 UPDATE 位置比较 WHERE、字段加一及紧邻的单行结果校验。按字段跨表比较行数时，还要求支持来自至少两张表。`allowed_values` 是可解析的筛选值，`writes_field` 和 `assigned_value` 区分仅筛选和直接赋值。
- `guard` 沿调用路径收集写入或下一跳之前的显式检查。`guard_predicate` 对比同时出现的检查和参数等值条件，保留无此检查的对照路径 `comparisons`。`co_write` 按根表和写入动词分别比较，已解析的同一事务只计一次。
- `transition` 允许单一显式证据。被调用函数须包含至少两个映射和拒绝兜底分支，调用方用 `?` 传播失败，并在该字段对应的 SQL 参数中引用返回变量。仅解析静态位置参数，引用不保证编码函数保持值不变。
- `supports`、`exceptions`、`unknown` 分别表示符合、存在差异、待核实。用 `path` 关联 `architecture.paths`，用 `fact`、`related` 关联 `operations[].facts`。`via` 给出校验或伴随写入路径，`entries` 给出可能到达该写入的上游入口。没有跟踪完整控制流、对象身份、动态 SQL、触发器和所有事务别名。需要人工区分批处理、补偿操作和真正的约束缺口。

构建时按待审 `rule` 保存，详情见 `boundary.invariant`。支持、差异、待核实和对照涉及的文件都参与版本计算。只改差异所在的文件也会阻止旧版本召回。新增写入文件需重新构建。

### 差异的适用范围

`architecture.invariants[].exceptions[].applicability` 按每一条约束和写入路径独立判断。三种结论都会保留在人工审核证据中。审核通过后，摘要依然标出差异及分类。新加调用方需要重建后才能识别。

```sh
jq '.architecture as $a | $a.invariants[] as $i | $i.exceptions[] |
    {writer: $a.symbols[($a.paths[.path].steps[-1].target // $a.paths[.path].entry)].operation,
     kind: $i.kind, constraint: $i.constraint, fact, applicability}' /tmp/discovery.json
```

- `verdict` 区分 `likely_exception`（有替代性检查或适用对象差异）、`possible_bypass`（发现直接偏离且未见等价检查）、`needs_review`（需要更多证据）。都不能自动放行写入或判断违规。
- `operation`、`target`、`reason` 概括操作、作用对象和分类依据。结合写入字段 `assignments`、筛选条件 `filters`、位置参数到标识符路径的映射 `bindings` 以及可能的关联来源 `projection` 回查。计算表达式不作为直接对象绑定。
- `actor` 来自可能代表操作主体的形参或配套写入。它区分 `fixed`、`parameter`、`mixed` 和 `unknown`。用 `actor_paths` 中的路径 ID 查看各直接调用点。固定参数可能代表人工用户，外部参数也可能来自定时任务，不能据此推断权限。
- 恢复操作的配套调用须直接出现在更新一行成功分支的第一条语句中，并用 `?` 传播失败。额外分支、闭包或前置语句可能使其无法执行，匹配到的写入证据保留为 `companion_execution_unresolved`。时钟上界和非空条件的先后顺序不影响判断。
- 适用范围分析使用有限的 Rust 语法和 SQLite 语句。主体和时钟参数依赖通用命名线索，例如 `principal` 和 `cutoff`。条件分支取词法证据，调用图只有已解析路径，无法证明记录 ID 一定不同或并发下的执行顺序。详见[六个写入点的复测](../../docs/aggregate-invariants.md#约束适用范围复测)。

## 输出与审核

- `operations[].facts` 包括事实 ID、路径对应的行号、检查、写入、事件、匹配分支等。条件内的事实保留 `nested` 和可识别的 `conditions`。操作带有符号、路径、行区间和文件摘要。
- `operations[].candidates` 给出模式、候选陈述及所引用的事实 ID。静态分析独立于模型，也独立于领域图常规的 400 个符号展示预算。
- 显式指定 `--llm-port` 后，客户端只向本机回环服务发送函数名和有界的操作事实。可用 `--model` 选择模型。模型需支持兼容 OpenAI 的聊天接口和 JSON 结构化响应。按事实种类和候选数排序，每次最多分析 `--limit` 个操作，默认 5，范围 1 到 32。单次输入只包含一个操作。模型可提出规则、术语、实体、聚合、事件、上下文或例外。无法据此确认跨模块边界。
- `model_suggestions` 记录模型名、候选及过滤数，`model_errors` 保留失败的操作。程序限制格式、引用范围及词项重合。引用存在也可能读反条件。审核时要检查早退、相反分支、间接写入和反例。

普通预览只更新代码索引。`knowledge build` 构建整个项目的知识图，把静态候选及仍有依据的已暂存模型建议放入审核流程。`--stage` 仅暂存本次范围内的模型建议，并触发一次全项目知识构建。已有同版本审核结果会保留。

```sh
memora knowledge build
memora knowledge discover --scope crates/memory --llm-port 18884 --limit 5 --stage
memora knowledge query 'Memory::transition' --candidates --limit 50
memora knowledge query aggregate --candidates
memora knowledge query context --candidates
memora knowledge inspect <id>
memora knowledge review <id> approve
```

构建时将两类边界存为待审的 `component`。通过 `knowledge inspect` 的 `boundary` 查看写入、事实、调用路径及所引用文件的摘要。修改任一证据文件后，旧结论即退出召回。新增的文件或未引用文件产生的新路径需要重建后才能识别。

审核前只在候选查询中可见。审核通过且证据有效的代码结论才进入 MCP `knowledge.recall` 和 [工作交接](../handoff/README.md) 的 `domain_context`。无须写入 memory 表。实现文件摘要变化会阻断旧规则召回。重新构建后如仍能提取出结论，会形成新版本，需重新审核。测试关联需要独立审核。

## 解释范围

[语法事实](../code/src/parse/facts.rs)来自语法树，当前分析 Rust 的函数体、常见数据库调用中的静态 SQL 字面量、显式检查、事件和分支。每个函数最多记录 96 个事实和 512 个调用绑定。动态 SQL、字符串常量间接引用、宏展开、复杂别名、隐式共享连接和完整控制流仍有盲区。条件记录最多保留三层可识别的外部路径。当前按整个文件检查失效，可能因无关修改而需要重新审核。

[组合模式](src/discovery.rs)给出直接证据，例如事务内的多次写入、带守卫的条件更新和枚举转换。相邻写入只能提示聚合候选，缺少某条写入不能证明业务不变量。文档声明可以单独作为设计意图召回。测试中解析到的调用和后续断言只构成待审线索。

## 复测

```sh
cargo build --locked --bin memora
python3 scripts/check_domain_discovery.py
python3 scripts/check_handoff_rules.py
cargo test --locked --test domain_discovery
```

[三模块回归](../../scripts/check_domain_discovery.py)复制当前工作树的模块源码到临时项目，先整体分析，再分别生成模块结果。脚本还会替换类型名、表名和目录名进行对照，在独立数据库中验证边界审核、MCP 召回及源码变更失效。加 `--out /tmp/domain-results` 可保存报告。加 `--llm-port 18884 --out /tmp/domain-results` 可保留本机模型结果。回归结果基于当时的源码，不能当作未见样本的准确率。
