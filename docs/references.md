# 九个项目的源码对比

以下链接固定到审阅时的 Git 提交。前三节关注采集、整理与治理，最后五项只检查单个切入点。这里记录源码行为和 Memora 的取舍，没有运行第三方服务或复用其代码。

## 1. 历史导入的提交边界

[memhub f923b861](https://github.com/shibing624/memhub/blob/f923b861e505043e296c22f549e59c2d441b83a3/memhub/hub/sources.py#L661-L708) 的流读取器恢复先前上下文，遇到缺换行的尾部即停止。[会话写入与游标推进](https://github.com/shibing624/memhub/blob/f923b861e505043e296c22f549e59c2d441b83a3/memhub/hub/sources.py#L1517-L1628) 又在更高一层区分未结束的轮次、落库收据和可推进位置。[ProcedureWriter 前的版本计划归并](https://github.com/shibing624/memhub/blob/f923b861e505043e296c22f549e59c2d441b83a3/memhub/coding/writer.py#L49-L81) 处理多个操作竞争同一旧版本的情况。

Memora 将已写完整的消息作为可搜索的观察，尚未结束的任务也可能产生候选。一次写入覆盖当前来源和检查点。因为不默认把会话晋升为知识，还能让人决定片段是否有独立价值。若以后自动总结整轮对话，必须另记轮次结束和提炼完成的状态。

[cross-agent-memory 6e95aed1](https://github.com/indamices/cross-agent-memory/blob/6e95aed1a89785f18a983429e74d146ad551e2da/connectors/index_claude_code.py#L214-L259) 的 Claude 入口按文件修改时间跳过旧文件，推迟活跃会话，并跟踪失败水位。[OpenCode 入口](https://github.com/indamices/cross-agent-memory/blob/6e95aed1a89785f18a983429e74d146ad551e2da/connectors/index_opencode.py#L152-L223) 依 session 更新时间升序推进，按 part 提取文本和 reasoning。升序有助于避免限额导致较旧会话被跳过，但时间相同的多个会话仍需要明确的边界处理。

Memora 对项目内 OpenCode 文本做快照比较，覆盖相同时间戳的原位改写。只采集关联角色明确的文本片段，排除 reasoning。代价是每轮仍要读项目投影。JSONL 增量以内容前缀判断，避免只靠文件时间。

## 2. 入口与后台整理

[memorix 34592bba](https://github.com/AVIDS2/memorix/blob/34592bba6845f701e721635690301e218555898d/src/hooks/normalizer.ts#L756) 把多个工具的生命周期事件转成内部格式，[准入判断](https://github.com/AVIDS2/memorix/blob/34592bba6845f701e721635690301e218555898d/src/hooks/admission.ts#L53) 与 [上下文工具注册](https://github.com/AVIDS2/memorix/blob/34592bba6845f701e721635690301e218555898d/src/server/tools/context.ts#L9) 分离。[项目维护任务](https://github.com/AVIDS2/memorix/blob/34592bba6845f701e721635690301e218555898d/src/runtime/project-maintenance.ts#L303) 调用 [反思聚类](https://github.com/AVIDS2/memorix/blob/34592bba6845f701e721635690301e218555898d/src/memory/sleep-reflection.ts#L199)，同一文件中有词项集合相似度、主题族、启发式合成、可选模型合成和过期检测。

Memora 将采集、候选、审核、分发分开。当前允许人选若干观察并输入摘要。后续自动整理应该复用同一份支持关系和审核路径。Hook 只做唤醒，避免与扫描器各写一次相同记忆。

## 3. 何时相信一条事实

[memnos 65efb1d9](https://github.com/thameema/memnos/blob/65efb1d9d87a7d7b592afb5ff2ed875bc73371a7/rust/src/store.rs#L3183-L3234) 按命名空间、主体和谓词组织替代操作，区分事件时间和观察时间，处理后到的旧事实。[授权查询](https://github.com/thameema/memnos/blob/65efb1d9d87a7d7b592afb5ff2ed875bc73371a7/rust/src/control.rs#L687-L704) 综合直接授权与角色授权。[代码锚点](https://github.com/thameema/memnos/blob/65efb1d9d87a7d7b592afb5ff2ed875bc73371a7/rust/src/code_anchors.rs#L41-L63) 使用文件内容的 Git blob 摘要，[漂移检测](https://github.com/thameema/memnos/blob/65efb1d9d87a7d7b592afb5ff2ed875bc73371a7/rust/src/code_anchors.rs#L155) 可在读取时关联文件变化。

Memora 用精确项目路径与显式单值主题确定当前事实。人批准新版本时核对上一个版本，在同一事务内关闭旧版本。当前没有完整的历史事实回填或服务端权限模型。未来代码锚点应把漂移作为复核线索，不能把路径未变化等同于事实已验证。

## 4. 其他五个设计细节

| 项目与源码 | 观察与可复用的设计 |
|---|---|
| [aletheia-mem 2d8d2c2b](https://github.com/mohamed-ashraf-elsaed/aletheia-mem/blob/2d8d2c2b6f05253e1254e7f6c7e080384175e9c6/src/store/reviews.mjs#L1-L20) | 审核标记与内容指纹绑定。修改候选应产生新版本，不能继承原审核结论。 |
| [shared-agent-memory 29e96c66](https://github.com/dan-calin/shared-agent-memory/blob/29e96c663a43da557c25132c4d569bce9d9e6b12/lib/secrets.js#L47-L116) | 组合模式、占位符和熵判断。Memora 目前只做简单过滤，导出前需要单独的隐私检查。 |
| [memryzed 8ad98ddb](https://github.com/hamzaarja/memryzed/blob/8ad98ddb2294deb34df10f7c562269a48370fe31/crates/memryzed-cli/src/commands/review.rs#L16-L46) | CLI 将待审交互交给 TUI。审核命令可与未来图形界面消费同一组领域操作。 |
| [superlocalmemory 578b4f65](https://github.com/qualixar/superlocalmemory/blob/578b4f65c2d1f779007e1765303cf1ee0fbceb21/src/superlocalmemory/cli/doctor_hook_spool.py#L1-L25) | 从诊断端暴露队列积压和丢弃情况。未来 Sources 应区分来源存在、最近成功与实际延迟。 |
| [cross-agent-memory-kit dd083856](https://github.com/internetyev/cross-agent-memory-kit/blob/dd0838568a797f3dcbeb6db760840c31e5410385/distill/provenance.py#L9-L42) | 规范化会话、路径、起止时间及采集方式。完整归因留在本地，按消费方权限生成不同投影。 |
