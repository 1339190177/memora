# memora-code

`memora-code` 负责单个 Git 工作树的结构索引、向量绑定、任务排序和检索。它依赖 `memora-storage` 与可选的 `memora-model`，不依赖 `memora-memory`。跨记忆、代码与决策的结果融合由 `memora-context` 完成。[工作台宿主](../../crates/runtime/src/indexing.rs)负责项目切换、文件轮询、模型进程和设备调度。所有持久状态都在本机 SQLite 中，数据库含源码片段，请按私有资料保管。

```mermaid
flowchart TB
  subgraph host["工作台宿主 · crates/runtime/indexing，HTTP 适配在 src/web.rs"]
    open["桌面或 Web 打开项目、检测变更"]
    pool["后台批量队列与按需正文队列"]
    route{"查询时 GPU 忙且 CPU 辅助进程可用？"}
    cpu["CPU 查询 · 暂停领取后台批次"]
    helper["CPU 辅助批量推理"]
    gpu["主服务 · 支持时使用 Metal"]
    web["Web 查找代码"]
    mt["可选 CPU 本地中译英"]
    first["原文结果立即返回"]
    keep["保留原文结果"]
  end
  subgraph core["memora-code"]
    git["已跟踪文件减去 Git 忽略项"]
    key{"工作树内容是否变化？"}
    blob{"同仓库 Git Blob、内容摘要、语法和提取版本命中？"}
    parse["Tree-sitter 并行解析与分块"]
    bind["事务更新路径、符号、调用和导入"]
    index["SQLite · BM25、位置 Trigram、结构关系"]
    queue["复用向量 · 缺失摘要按文件轮转、同层 PageRank"]
    vectors["校验作用域与输入后提交向量"]
    matrix["常驻矩阵或 SQLite 扫描"]
    rank["原文混合排序与可见性校验"]
    english["英文独立词项检索"]
    rrf["复核两路文件 · 按文件 RRF 融合并保留原首位"]
  end
  open --> git --> key
  key -->|新增或修改| blob
  key -->|删除或忽略| bind
  key -->|未变| queue
  blob -->|复用解析产物| bind
  blob -->|未命中| parse --> bind
  bind --> index --> queue --> pool
  pool -->|批量或按需| gpu
  pool -->|积压且空闲| helper
  helper --> vectors
  gpu -->|索引批次| vectors --> matrix
  web -->|原文| rank
  web -->|有向量| route
  route -->|是| cpu
  route -->|否| gpu
  cpu -->|失败或超时| gpu
  cpu -->|查询向量| matrix
  gpu -->|查询向量| matrix --> rank
  index --> rank --> first
  rank -->|前八条缺失正文| pool
  web -->|中文且已配置| mt --> english --> rrf
  first --> rrf
  first -->|未配置、超时或不可用| keep
```

- [工作树与解析缓存](src/blob.rs)按实际工作区字节计算 Git Blob ID 和 BLAKE3，包含未提交修改。同一数据库内的关联工作树共享解析产物和正文位置表。路径、依赖边和搜索结果按项目重建。没有索引时可先查字面行。标识符使用 FTS5 trigram，正文每六个字节采样一次，至少八字节的查询检查六种对齐并核对原文。
- [向量队列](src/automatic.rs)优先处理交互、变更和近期文件。默认只批量生成符号与模块摘要。已有正文参与后续查询。CLI 的 `code --refine` 可尝试在当次查询等待最多 16 个正文向量，详见[精排对照](../../eval/indexing/refinement.md)。
- [设备路由](../../crates/runtime/src/indexing/router.rs)只用于工作台托管的模型。CPU 查询预算 180 ms，辅助服务失败后回到主服务。模型不可用时仍可查词项。macOS 常驻矩阵调用 Accelerate。独立 MCP 需显式启用 `mcp --code`，可复用矩阵。单次 CLI 直接读取 SQLite。两者均不借用工作台 CPU 端口。
- [中文扩展](../../crates/runtime/src/indexing/translate.rs)由 Web 界面分两次请求。配置可信的绝对路径 `MEMORA_MT_PYTHON` 和 `MEMORA_MT_ZH_EN` 后重启宿主。前者指向已安装 `ctranslate2` 和 `sentencepiece` 的 Python，后者指向本地 OPUS-MT zh-en CTranslate2 模型目录，含词表和 `source.spm`、`target.spm`。无自动下载。只向翻译进程传入问题。原文检索与翻译并行，英文只查词项，两路按文件去重后以权重 1 和 0.75、常数 5 融合。300 ms 预算从翻译入队起算，超时丢弃补充结果，不强制中断在途计算。

详见[宿主架构](../../docs/architecture.md)和[分阶段实测](../../eval/indexing/scheduling.md)。
