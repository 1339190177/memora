# 纯代码候选重排序评测

2026-12-18 在 [Memora 公开快照 28c6552](https://github.com/phodal/memora/tree/28c65525a1a5b6b5b3aa36e4d41d48457d60a171) 上，对新问题比较 Memora 和 Augment 的文件定位。**新盲测首位命中 21/32，Augment 为 15/32。** 关闭重排序时 Memora 为 17/32。两边只有源码。重排序使用额外的本机聊天模型，单题中位耗时增加约 1.9 秒。

## 首次盲测

| 32 道新题 | 文件 Top 1 | Top 3 | Top 5 | MRR@5 | 中位耗时 |
|---|---:|---:|---:|---:|---:|
| Memora 词项 | 16 | 21 | 24 | 0.590 | 15.4 ms |
| Memora 词项 + 向量 + 调用扩展 | 17 | 26 | 28 | 0.661 | 53.2 ms |
| Memora 再加候选重排序 | 21 | 27 | 28 | 0.742 | 1,957.8 ms |
| Augment | 15 | 23 | 27 | 0.611 | 1,879.7 ms |

[题集](cases.tsv) · [Memora 逐题排名](results.tsv) · [Augment 逐题排名](auggie.tsv)

- 首位命中有 12 题重合，9 题只有 Memora 命中，3 题只有 Augment 命中，另有 8 题双方均未命中。中文题首位为 11 对 7，英文题为 10 对 8。单仓库、合成问题和小样本限制了结论的适用范围。
- 相对初排，6 题升到首位，2 题掉到第二。第 24 题根据进度计算中的边界条件定位到桌面端格式化函数。第 29 题却把原本命中的浏览器设置代码换成了桌面端实现。文件、符号名、起始行同时匹配的首位命中从 9 提到 16。
- 第 5、11、30、32 题的目标文件始终未进前五。第 3 题的生成问题含函数名，第 11 题没有描述具体行为，第 19 题只泛问错误显示。全部保留原题和原分。在这些问题上，单一指定答案可能无法反映其他片段的价值。

## 补充检查

新题揭晓后，为检查描述模糊对结果的影响，保持同一构建和提示词，另外抽取 16 个未用过的目标函数。由实现者阅读源码后编写问题，尽可能说明平台、具体行为或测试目的。问题写完后才运行两种检索，未用这组题调参。该组与首次盲测分开报告。

| 16 道补充题 | 文件 Top 1 | Top 3 | Top 5 | MRR@5 | 中位耗时 |
|---|---:|---:|---:|---:|---:|
| Memora 初排 | 10 | 13 | 13 | 0.708 | 64.9 ms |
| Memora 重排序 | 12 | 13 | 13 | 0.781 | 1,871.2 ms |
| Augment | 10 | 14 | 15 | 0.745 | 1,738.5 ms |

[补充题](specific.tsv) · [Memora 排名](specific-results.tsv) · [Augment 排名](specific-auggie.tsv)

第 3 题询问项目切换后如何丢弃过期响应。模型选中初排第 6 个符号，目标文件从第 3 升到首位。第 13 题询问试算如何纳入待审记忆，Augment 首位命中，Memora 的前 12 个符号里没有目标函数。此时重排序无法恢复目标。

## 上一轮的 9 道第二名

[上轮问题](../blind/cases.tsv)已用于开发，仅作回归检查。按[上次提交的结果](../blind/retest.tsv)锁定第二名的 9 道题。[重排序后](development.tsv)，9 题指定的文件和符号均升至第一。

| 题号 | 目标符号 | 被选中的符号原排名 |
|---|---|---:|
| 1 | open_connect | 2 |
| 3 | search_box | 4 |
| 4 | project_label | 2 |
| 6 | inbox_filters_and_summary_provenance_share_project_scope | 2 |
| 10 | formatAnswer | 2 |
| 11 | new（ChatDock） | 2 |
| 12 | set_panel | 2 |
| 24 | showUpdate | 2 |
| 29 | match_row | 6 |

全组首位从 18/32 提高到 29/32。另有第 9、15、30 题升至首位。第 8 题由第一退到第二，首位变为 `src/domain.rs`。第 4 题的浏览器和桌面实现都能根据路径后缀消除重名，原题未限定平台。按冻结的桌面目标评分，这一题的提升未必改善使用体验。

## 方法与复现

1. 在前两组共 56 个目标之外，[生成脚本](../blind/generate.py)用 `e47e141` 的索引按固定哈希抽取 32 个不同文件的函数。使用本机 Llama 3.1 8B 按函数源码生成问题，中英文各 16 道。封存题集后才实现重排序。题集 SHA-256 为 `dfe3011919b2bbc77e95ccaf5eeaf6e5956a816177ca0af553fb0eb63ff742a0`。补充组再次排除已用的文件和符号组合。
2. 初排沿用词项、Qwen3-Embedding-0.6B-Q8_0 和调用扩展。重排序用本机 Qwen4-35B-A3B UD-Q4_K_M 选择前 8 个符号中的一个，提升到首位。只提供问题、文件相对路径、符号名和代码片段。比较前后结果，逐题检查其余命中和证据保持相同顺序。重排序不可用时评测中止。首次揭晓前冻结的实现校验值为 `43b6df323586f223d888db3dc6f0d64ec401321f271f6ed30f1fe47acd9f6a3e`，由下方命令生成。
3. 双方索引同一份只保留 51 个源码文件的归档，Memora 有 602 个定义、968 个向量，导入消息为零。Auggie CLI 1.3.0-prerelease.202612140912（70db6a35）经已登录的 MCP 工具 `codebase-retrieval` 查询。只传公开源码和问题。Auggie 的原始行和过滤源码行来自同一响应。
4. Memora 取前 12 个符号，Augment 取返回的 Path 块。按首次出现去重，前五文件之外记零，MRR@5 为倒数排名均值。附属调用路径不计分。`selected_rank` 记录选中符号在初排中的位置。每题一次，排除建索引，Memora 含 debug CLI 启动和推理，Augment 含已初始化 MCP 的网络往返。并发负载、缓存和返回长度未标准化，耗时仅供参考。

使用归档中的题集复现。先启动兼容的本机向量服务和支持 JSON Schema 的聊天服务，按实际端口调整。最后两条命令会把固定公开源码和问题交给 Augment。

```sh
shasum -a 256 crates/context/src/code.rs crates/context/src/code/rank.rs crates/memory/src/models.rs src/main.rs | shasum -a 256
cargo build --locked
python3 eval/compare.py --blind --embedding-port 18885 --rerank-port 18884
python3 eval/compare.py --second --embedding-port 18885 --rerank-port 18884
python3 eval/compare.py --specific --embedding-port 18885 --rerank-port 18884
python3 eval/compare.py --second --auggie
python3 eval/compare.py --specific --auggie
```
