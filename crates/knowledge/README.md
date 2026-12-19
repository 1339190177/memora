# Code → DDD 领域候选

在 Git 项目根目录预览。默认 CLI 先更新代码索引，分析已跟踪的 Rust 文件，包括已保存、尚未提交的修改。省略 `--scope` 会分析整个项目。目录名只用于过滤，新增模块无需配置名称或规则。

```sh
memora knowledge discover --scope crates/memory
memora knowledge discover --scope crates/handoff/src/work.rs
memora knowledge discover --scope crates/code --llm-port 18884 --limit 5
```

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
memora knowledge inspect <id>
memora knowledge review <id> approve
```

审核前只在候选查询中可见。审核通过且证据有效的代码结论才进入 MCP `knowledge.recall` 和 [工作交接](../handoff/README.md) 的 `domain_context`。无须写入 memory 表。实现文件摘要变化会阻断旧规则召回。重新构建后如仍能提取出结论，会形成新版本，需重新审核。测试关联需要独立审核。

## 解释范围

[语法事实](../code/src/parse/facts.rs)来自语法树，当前分析 Rust 的函数体、常见数据库调用中的静态 SQL 字面量、显式检查、事件和分支。每个函数最多记录 96 个事实。动态 SQL、字符串常量间接引用、宏展开、跨函数副作用和完整控制流仍有盲区。条件记录最多保留三层可识别的外部路径。当前按整个文件检查失效，可能因无关修改而需要重新审核。

[组合模式](src/discovery.rs)给出直接证据，例如事务内的多次写入、带守卫的条件更新和枚举转换。相邻写入只能提示聚合候选，缺少某条写入不能证明业务不变量。文档声明可以单独作为设计意图召回。测试中解析到的调用和后续断言只构成待审线索。

## 复测

```sh
cargo build --locked --bin memora
python3 scripts/check_domain_discovery.py
python3 scripts/check_handoff_rules.py
cargo test --locked --test domain_discovery
```

[三模块回归](../../scripts/check_domain_discovery.py)复制当前工作树的模块源码到临时项目，生成全部结果后才核对预期。加 `--llm-port 18884 --out /tmp/domain-results` 可保留本机模型结果。回归结果基于当时的源码，不能当作未见样本的准确率。
