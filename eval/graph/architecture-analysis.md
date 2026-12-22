# Architecture Analysis · Pero 验收

实测环境为 Apple M4 Max、64 GiB，Memora release CLI 和 Desktop dev test。使用 Pero
`bab5d83356144475b18861f72b718d992dbc7770`（HEAD）及第一父提交
`f476a613e17734cebd61329a93b2c0b908673d7c`，独立 SQLite 数据库。
Graph Studio 范围中的 HEAD 包含 4,554 个文件、84,326 个符号、341 个目录和
1,150,761 条修订关系（含未解析和辅助关系）。所有测量使用提交视图，无模型调用。
内存取 macOS `/usr/bin/time -l` 的 maximum resident set size，单位 MiB。

## 架构投影与缓存

| 场景 | 总耗时 | 峰值 RSS | 缓存状态 |
| --- | ---: | ---: | --- |
| 第一父提交，全新数据库 | 31.891 s | 2,467.08 | computed |
| HEAD，复用已有解析缓存 | 7.396 s | 2,460.86 | repartitioned |
| HEAD，三次热查询中位数 | 46 ms | 12.02 | hit |
| HEAD，Wiki 导出 | 50 ms | 12.48 | hit |

分析阶段计时（经 `MEMORA_INDEX_PROFILE=1` 实测）。父提交目录投影 23.309 ms、
划分 47.005 ms，HEAD 分别为 24.109 ms、45.701 ms。总耗时及内存峰值主要由
已有完整修订图的源文件解析、关系构建与装载决定。热架构命中直接读取持久化投影。

父提交到 HEAD 的目录间调用和导入由 19,464 条增加到 19,508 条，拓扑指纹变化，
划分重新计算。两边都是 39 个社区；39 个社区 ID 与全部 341 个目录的所属社区保持一致。
HEAD 图报告 9 组目录循环依赖、7,992 条歧义跨目录调用或导入关系，无不可读源文件。
Wiki 共 40 份 Markdown 文件，检查所有页间链接均存在。

## 导航与真实 MCP

初次实测发现 Pero 完整修订图超过已有 bulk cache 持久化预算，导致每次导航都
重新构建约 2.4 GiB 的图。最终实现改用已有 SQLite 修订导航索引并补足位置、文件清单
和 AST 调用事实。首次调用仍需构建索引，后续按需读取关系。下表来自最终 release CLI
（前面的索引构建只测一次，后续查询复用该索引）。

| 场景 | 总耗时 | 峰值 RSS |
| --- | ---: | ---: |
| 调用链首次构建修订导航索引（已有解析缓存） | 9.233 s | 2,448.00 |
| 相同调用链热查询 | 156 ms | 14.17 |
| 调用者热查询 | 108 ms | 13.92 |
| 文件大纲热查询 | 47 ms | 11.12 |

SQLite 修订导航索引的估算占用为 208,470,433 字节（198.81 MiB）。
调用链冷、热 JSON 逐字段一致，真实调用点为 `ArtifactThumbnail → readArtifactSnapshot`。
MCP stdio 经 initialize、tools/list、tools/call 直接验证，架构概览 38 ms、
单社区 37 ms、路径 140 ms、调用者 94 ms、文件大纲 38 ms。

## PR 重叠与 Graph Studio

比较两个真实分支头 `1cb351192`、`e7abf52e7`，共同 base `19ad25ca6b`。
结果共有 19 个共享变更文件、12 个共享符号、4 个共享社区及 17 个共享直接依赖者。
最终 MCP `code.pr_overlap` 耗时 25.215 s，与首次 CLI 的完整 JSON 相同。
初次 CLI 测量峰值 4,814 MiB，之后调整为先顺序执行语义 diff 再装载共同 base 图，
避免让 base 图与 diff 的多份修订图同时存活。最终 MCP 响应未独立测量峰值。
这里的交集是协作复核证据，未执行 Git 合并。

Desktop 的真实 checkout 加载测试 `inspect_checkout` 通过。输出与 CLI 同为
341 个目录、39 个社区、9 组目录依赖循环，另有 64 组文件导入循环。
测试复核真实调用链的定义和关系行号。该测试加载 Graph Studio 数据模型，
未启动 Desktop 窗口进行交互操作。

## 复现

```sh
cargo build --release --locked --bin memora
memora --project "$PERO" --db "$DB" code architecture --head f476a613e --format json
memora --project "$PERO" --db "$DB" code architecture --head bab5d8335 --format json
memora --project "$PERO" --db "$DB" code architecture --head bab5d8335 --format summary
memora --project "$PERO" --db "$DB" code architecture --head bab5d8335 --wiki "$WIKI" --format summary
memora --project "$PERO" --db "$DB" code path ArtifactThumbnail readArtifactSnapshot \
  --from-file apps/scientific-viewer/ui-src/artifact-thumbnail.tsx \
  --to-file apps/scientific-viewer/ui-src/artifact-source.ts --head bab5d8335
memora --project "$PERO" --db "$DB" code pr-overlap --base 19ad25ca6b \
  --head 1cb351192 --head e7abf52e7
```

## 回归与发现

架构单元及集成测试（4）、code graph 回归（35）、MCP 常规测试（22）及
Desktop 提交图夹具和真实 Pero checkout 测试均通过。CLI release 构建、Clippy
和 Desktop 编译检查通过。MCP 默认 code 模式首次列出 3+1 工具，通过
`tool.search` 按名称发现五个新增工具，再调用架构概览成功。
另外单独运行 CI 标记为 ignored 的严格检索质量套件，当前分支和基线
`977d248` 都为 0/16 通过，因此不能据该套件主张工具检索质量已通过。
