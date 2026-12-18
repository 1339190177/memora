# Graph P0 预注册

- 旧版固定为 0f7163ce6290e036c0185d9e0e7f16922c1ae340，公开快照与源码扩展名沿用 compare.py。无历史、无文档。开发只用旧题，主要复测 rerank/cases.tsv。先冻结 Rust 实现，再运行 sample.py 查看新目标。
- 以旧版索引中 10–100 行函数为全集，包括测试。按相对路径和短符号名排除 memora、holdout、blind/cases、rerank/cases、rerank/specific。SHA-256 固定盐 memora-graph-p0，每文件最小哈希，整体取最小 32 个，顺序即题号。
- 读抽中源码人工命题，奇数中文、偶数英文。明确平台或场景和一个可辨别的行为，测试指出验证目的。不得提供答案路径、目标标识符、行号或整行代码。不因难度、图连通性或得分换题。先锁定全部问题再评测。仅向隔离的 Auggie MCP 传公开源码和问题。
- 同一题比较旧版 --no-expand、旧版默认、新版默认，均混合检索且不重排。另报新版 --rerank 和 Auggie codebase-retrieval。每题每种一次有效响应，服务错误可重试，记录失败。Memora 限 12，按相对路径、短名及定义起始行同时匹配计算 Symbol Recall@8 和符号 Top 1。文件按返回顺序去重取首位。关联路径不计入命中。Augment 只接受有序且明确标识定义起始行和符号的结果，否则仅评 Path。逐题配对列增减，中位延迟不含建索引。旧题和新题分开。
- 另抽查公开快照中按 SHA-256(path:caller_start:site:target_path:target_start) 排序最小的 24 个已连调用点，无法证实单列。以附件所述模型状态查询作为跨层诊断，前八须同时有浏览器入口、服务分发和检查实现。诊断不并入盲测。
