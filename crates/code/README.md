# memora-code

`memora-code` 负责单个 Git 工作树的结构索引、向量绑定、任务排序和检索。它依赖 `memora-storage` 与可选的 `memora-model`，不依赖 `memora-memory`。跨记忆、代码与决策的结果融合由 `memora-context` 完成。[工作台宿主](../runtime/src/indexing.rs)负责项目切换、文件监听和轮询、模型进程和设备调度。所有持久状态都在本机 SQLite 中，数据库含源码片段，请按私有资料保管。

## 检索范围与刷新

- 默认常驻矩阵仍计算全部点积。按定义合并正文和摘要，保留最接近的 1,536 个定义以及已有词项、精确名称和显式位置候选，再为相关文件计算模块相似度。显式模块检索、正文精排和 SQLite 流式路径不使用该裁剪。
- 自然语言排序考虑明确的语言名、唯一标识符、数值与周围词项。多个嵌套方法共同命中时，包含它们的函数也能获得支持。语言偏好只调整排序，其他语言仍可返回。
- 工作台接收文件事件，合并 35 毫秒内的连续保存。每两秒仍会检查 Git 清单与文件状态。同一次监听中，Unix 文件的设备号、inode、修改时间、大小、非整秒 ctime 和库内摘要都一致时可跳过重复读取。显式刷新、重新打开和其他平台仍读取文件。命中时仍核验当前 Git 可见性和文件内容。
- 小批替换沿用原有导入绑定时，按新旧定义名、修改文件的调用点、别名和转发证据重新解析受影响的调用。目录摘要只重新汇总受影响的祖先目录，并保留同目录其他文件的贡献。新增或移除源码、导入变化、清单变化以及超过 32 个源码文件的替换会触发全项目重新链接。
- Go 支持函数、方法、类型、接口与常量声明。只对同目录顶层调用和同一已跟踪 `go.mod` 下的显式包调用尝试静态链接。`code-deps` 的 Go 依赖只展示存在已解析调用的文件。外部包、动态分派、构建标签和 `replace` 规则未解析。
- Markdown、MDX、SQL 仅进入独立的 SQLite FTS5 文本索引。命中需要核对当前文件内容和行号。建议用文件名或短原文片段，最多 12 个分词。文档不占用代码摘要队列。
- 空库的首条名称匹配可附带声明预览，仍标为 `text`。默认查询只有在名称唯一、非生成代码、没有额外定位线索且首个结果通过当前文件校验时才跳过模型。显式模块或正文精排保留原检索流程。

```mermaid
flowchart TB
  subgraph host["工作台宿主 · crates/runtime/src/indexing，HTTP 适配在 src/web.rs"]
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
    docs["同仓库、同路径、同 Blob 共享定义、片段和标识符全文索引"]
    pos["按内容切段 · 只写缺失的正文 Trigram 段"]
    index["SQLite · BM25、位置 Trigram、结构关系"]
    queue["复用向量 · 缺失摘要按文件轮转、同层 PageRank"]
    vectors["校验作用域与输入后提交向量"]
    matrix["常驻矩阵或 SQLite 扫描"]
    rank["原文混合排序与可见性校验"]
    english["英文独立词项检索"]
    verify["用新 Git 清单复核首屏文件 · 复用重复候选"]
    rrf["按文件 RRF 融合并保留原首位"]
  end
  open --> git --> key
  key -->|新增或修改| blob
  key -->|删除或忽略| bind
  key -->|未变| queue
  blob -->|复用解析产物| bind
  blob -->|未命中| parse --> bind
  bind --> docs --> index
  parse --> pos --> index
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
  web -->|中文且已配置| mt --> english --> verify --> rrf
  first --> verify
  first -->|未配置、超时或不可用| keep
```

- [工作树与解析缓存](src/blob.rs)按实际工作区字节计算 Git Blob ID 和 BLAKE3，包含未提交修改。同一数据库内的关联工作树共享解析产物和正文位置表。路径、依赖边和搜索结果按项目重建。没有索引时可先查字面行。
- [全文索引复用](src/postings.rs)还要求相对路径一致，因为 BM25 文档包含路径词项。不同工作树的符号和片段指向同一批不可变文档。修改、改名或忽略文件只解除当前工作树的引用。最后一个引用删除时回收文档。标识符使用 FTS5 trigram。项目摘要、调用关系、向量绑定和可见性仍按工作树管理。
- [正文位置索引](src/trigram.rs)按片段内容选择段边界，每段最多 64 个片段。段内每六字节采样一次，三字节词项和两字节位置合计五字节。至少八字节的查询检查六种对齐并核对原文。编辑时只写同仓库缺失的段。旧位置表在项目首次刷新前仍可读，提取版本变化会触发该项目重建。
- [向量队列](src/automatic.rs)优先处理交互、变更和近期文件。默认只批量生成符号与模块摘要。已有正文参与后续查询。CLI 的 `code --refine` 可尝试在当次查询等待最多 16 个正文向量，详见[精排对照](../../eval/indexing/refinement.md)。
- [设备路由](../runtime/src/indexing/router.rs)只用于工作台托管的模型。CPU 查询预算 180 ms，辅助服务失败后回到主服务。模型不可用时仍可查词项。macOS 常驻矩阵调用 Accelerate。独立 MCP 需显式启用 `mcp --code`，可复用矩阵。单次 CLI 直接读取 SQLite。两者均不借用工作台 CPU 端口。
- [中文扩展](../runtime/src/indexing/translate.rs)由 Web 界面分两次请求。配置可信的绝对路径 `MEMORA_MT_PYTHON` 和 `MEMORA_MT_ZH_EN` 后重启宿主。前者指向已安装 `ctranslate2` 和 `sentencepiece` 的 Python，后者指向本地 OPUS-MT zh-en CTranslate2 模型目录，含词表和 `source.spm`、`target.spm`。无自动下载。只向翻译进程传入问题。原文检索与翻译并行，英文只查词项。扩展请求重新获取 Git 可见文件清单，校验首屏与英文候选共用文件的摘要。重复命中直接沿用首屏片段和调用关系。两路按文件去重后以权重 1 和 0.75、常数 5 融合。300 ms 预算从翻译入队起算，超时丢弃补充结果，不强制中断在途计算。


详见[宿主架构](../../docs/architecture.md)和[分阶段实测](../../eval/indexing/scheduling.md)。

各方案的实测收益、退化与选择依据见 [Pero 索引与检索算法复盘](../../docs/pero-indexing-retrospective.md)。
