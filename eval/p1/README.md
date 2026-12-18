# Graph P1 评测

**P1 在 16 条针对性路径上多找齐 9 条，末端符号多找回 4 个。32 道全新单目标盲题的 Symbol Recall@8 保持 31/32。** 不重排时文件首位比真实 Auggie 少 8 题，加本机重排后多 4 题。两组任务的目的和难度不同，分开报告。

## 1. 单独测 Graph

[预注册协议](protocol.md)固定了[16 道诊断题](paths.tsv)。前十题要求浏览器入口、Rust 分发定义和实际实现同时进入前八，后六题要求 Rust 调用者和实现同时进入前八。第一题复用上轮的模型状态问题。全部允许用于开发。只计算主命中，调用方列表和返回的路径说明不占位也不计分。

| 混合检索，关闭重排 | 末端 Symbol Recall@8 | Path Recall@8 | 找齐且有对应连接 | 中位耗时 |
|---|---:|---:|---:|---:|
| P0 | 8/16 | 2/16 | 1/16 | 73.6 ms |
| 仅新增 Rust 类型推断 | 9/16 | 4/16 | 3/16 | 74.5 ms |
| 仅新增 HTTP 关联 | 9/16 | 5/16 | 4/16 | 73.2 ms |
| P1 两项一起 | 12/16 | 11/16 | 11/16 | 77.0 ms |

相对 P0，类型推断单开分别增加 6.25 和 12.50 个百分点，HTTP 单开增加 6.25 和 18.75 个百分点。合用增加 **25.00 和 56.25 个百分点**。末端符号和文件 Top 1 在四组均为 0/16，前八里的覆盖提升没有解决首位定位。

| 子集 | 指标 | P0 | 仅类型 | 仅 HTTP | P1 |
|---|---|---:|---:|---:|---:|
| HTTP / Command | 末端符号 | 6/10 | 6/10 | 7/10 | 9/10 |
| HTTP / Command | 完整路径 | 1/10 | 1/10 | 4/10 | 8/10 |
| Rust 方法 | 末端符号 | 2/6 | 3/6 | 2/6 | 3/6 |
| Rust 方法 | 完整路径 | 1/6 | 3/6 | 1/6 | 3/6 |

- P1 新找齐第 1、2、3、4、5、7、8、11、16 题，末端新增第 1、4、5、16 题，两项均无丢失。第 1 题的 `checkModels → dispatch → status` 从第 1、第 9、前十二外变成第 1、第 4、第 3。证据还给出 `web/app.js:125 api`、操作名 `model_status` 和 `src/web.rs:644` 分支。
- HTTP 仅在返回的操作名、入口、分发和实现都吻合时计对应连接。Rust 方法检查索引里的直接调用边，包括低置信度推测。这个附加指标区分共同上榜和真实的检索证据。仅 HTTP 时第 2 题虽然三处都在前八，推荐路径却是 `recent_projects`。合用时字段类型把 `self.library.open` 解析到 `Library::open`，才给出正确的 `open_folder` 分支。
- 第 9 题要找聊天面板停靠逻辑，P1 误推了 `sync_settings`。第 10 题的聊天请求涉及二级分发，未连通。第 13–15 题已有构造器类型边，末端仍在前十二外。只取一条路径会遗漏相关分支，类型边也可能被大量同类调用稀释。

## 2. 新盲测与 Augment

[新盲题](cases.tsv)每题只有一个目标定义，因此仅测符号与文件。Path Recall 只在上面的多节点诊断集上计算。每题相当于 3.125 个百分点。

| 32 道新题 | Symbol Recall@8 | 文件 Top 1 | 符号 Top 1 | 中位耗时 |
|---|---:|---:|---:|---:|
| P0 | 31 | 18 | 15 | 74.6 ms |
| 仅类型 | 31 | 19 | 15 | 72.8 ms |
| 仅 HTTP | 31 | 18 | 15 | 73.5 ms |
| P1 | 31 | 19 | 15 | 75.2 ms |
| P1 + 本机重排 | 31 | 31 | 30 | 6,704.8 ms |
| Auggie MCP | 不可比 | 27 | 不可比 | 1,743.7 ms |

- **P0 → P1** 文件首位新增第 1、6 题，丢失 32，净增 1 题。符号首位新增 1、6，丢失 4、32，净增 0。第 4 题从搜索模型可执行文件的函数转向同文件的加载函数。第 32 题被收件箱测试挤到第三。四组都漏了第 7 题的桌面摘要切换函数，排第一的是浏览器实现。基线只剩一题的召回提升空间。
- **P1 → 本机重排** 文件首位新增 3、11、15、17、19、21、22、27、28、29、30、32，无丢失。符号首位新增上述 12 题及 4、8、13、31，丢失 16。第 16 题误选同文件的版本比较函数。重排只把前八中的一个候选移到首位，未改变任何前八集合。
- **文件首位对 Auggie** 未重排时仅 P1 命中 6、10，仅 Auggie 命中 3、11、15、17、19、21、27、29、30、32。加重排后仅 Memora 命中 6、10、22、28，仅 Auggie 命中 0 题，双方都漏 7。净多 4 题即 12.5 个百分点，中位耗时约为 Auggie 的 3.85 倍。小样本、单仓库，无法据此推断稳定优势。
- 补充[旧题回归](regression.tsv)中，上一套 Graph 盲题的前八保持 29/32，文件首位 23 → 22，符号首位 19 → 20。更早的重排题集分别保持 25、16、9。两组均关闭重排。

## 3. 证据与边界

1. 基线 92c7bc1。先在 fde6483 固定协议和[哈希抽样](sample.py)，在 5273ac3 冻结实现后才抽取并阅读新目标。排除前六套题和诊断路径节点，按文件抽到 32 个不同文件的函数。由实现者看源码编写中英文各 16 题，未经独立出题者复核。题集于 38d35e4 锁定，SHA-256 为 `789d99da78a4a76aa164388eaf97583f2686a5ec407d24456d9e67df9e65c1e2`。未根据分数筛题。已知目标的行为描述可能比自然用户问题更具体。
2. [compare.py](../compare.py) 只取 [28c6552 的公开源码](https://github.com/phodal/memora/tree/28c65525a1a5b6b5b3aa36e4d41d48457d60a171)。双方各索引这 51 个文件。Memora 使用空临时 home、独立数据库、零历史。两版各有 602 个定义，逐条比对定义、编号、编码输入后共享 968 个 Qwen3-Embedding-0.6B-Q8_0 向量。仅类型组删除 HTTP 入口和新增的 JSON 宏内调用，仅 HTTP 组恢复 P0 调用图并保留无需类型推断的新增 JSON 调用。两组都用 P1 查询器，测的是整组证据和相关排序的作用。消融仅修改评测库，未增加产品开关。
3. [本机逐题结果](results.tsv)保留前十二个主命中，按相对路径、定义起始行、短符号三者完全一致计分。文件取主命中首次出现的前五个不同路径。排名 0 表示窗口外，`ranks` 按入口到实现排列，`evidence` 给出推断依据或所选链路。重排使用 Qwen4-35B-A3B UD-Q4_K_M，逐题核对移动位置和剩余顺序。
4. [真实 Auggie 逐题结果](auggie.tsv)来自 CLI 1.3.0-prerelease.202612140912（70db6a35）的 MCP `codebase-retrieval`。隔离公开快照，禁用工作区发现、会话、扩展、规则和技能，只发送问题，未发送答案、历史或本地改动。返回的 Path 代码段可含多个定义，缺少可核对的定义顺序，仅比较首个文件。计时为每题每组一次有效查询，排除建索引。Memora 包含 debug CLI 启动及本机推理，Auggie 包含已初始化 MCP 往返。硬件负载、缓存和返回量未统一。
5. [调用变化](changes.tsv)按调用者、行、名称和目标对照。连接数 2,052 → 2,061。P1 记录 819 个类型提示，其中 203 个能连到定义。新增 33 条，失去 25 条旧推测，差额还涉及同一行多个接收者。移除了哈希计算误连到服务器更新、界面事件误连到停靠组件等错误，但也丢了 `src/main.rs` 的 13 处原本可用的弱连接。纯源码缺少 Cargo 包信息，显式导入无法解析时会阻止同名回退。边数不能直接代表准确率。
6. **冻结后的独立修补** 在当前拆分 crate 的仓库中，`crate::models::status` 还经过库根的转发。bedcf64 增加对受 Git 跟踪的 Cargo 本地路径依赖的支持，限库根直接引入的常规模块。工作树本机执行 `memora code model_status --lexical`，前三为 `crates/memory/src/models.rs:113 status`、`src/web.rs:552 Workbench::dispatch` 和 `web/models.js:6 checkModels`，分支在第 648 行。该检查没有交给 Augment，也没有计入上述分数。[独立比对](verify.py)确认纯源码快照不含 Cargo 清单，修补前后重建的十张索引表逐行相同。没有用补丁后的模型查询替换冻结结果。

## 4. 复现

离线运行 `python3 eval/p1/report.py` 校验已归档的坐标、排名、重排顺序和逐题得失。全量复跑需要 Python 3.10+、Git、Rust 和本机模型。下例按主 README 启动向量及聊天服务后运行，端口可调。执行 `auggie.py` 需要已登录的 Auggie，会把公开源码和固定问题交给 Augment。

```sh
work=$(mktemp -d)
mkdir "$work/base" "$work/p1" "$work/out"
git archive 92c7bc1433a3b4505d276122b5b9ef24fe6098ef | tar -x -C "$work/base"
git archive 5273ac3bf7b639871696042bc0ddf8ed864ea999 | tar -x -C "$work/p1"
cargo build --locked --manifest-path "$work/base/Cargo.toml" --target-dir "$work/old"
cargo build --locked --manifest-path "$work/p1/Cargo.toml" --target-dir "$work/new"
p0="$work/old/debug/memora"
p1="$work/new/debug/memora"
python3 eval/p1/index.py --work "$work/db" --baseline "$p0" --binary "$p1" \
  --embedding-port 18885 --rerank-port 18884
python3 eval/p1/run.py --work "$work/db" --baseline "$p0" --binary "$p1" --out "$work/out"
python3 eval/p1/regression.py --work "$work/db" --baseline "$p0" --binary "$p1" --out "$work/out"
python3 eval/p1/auggie.py > "$work/out/auggie.tsv"
python3 eval/p1/report.py "$work/out"
cargo build --locked
python3 eval/p1/verify.py "$p1" target/debug/memora
```
