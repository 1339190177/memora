# 双语任务检索消融

2026-12-21，以 dc6186b 为基线开发。在 `code.task` 首次响应中，逐条核对文件、行号和去首尾空白后的源码，全部出现才算完整。预算为 8192 个 cl100k_base token。只评有答案的题目。[逐题证据位图](profiles.tsv)中，1 表示可见，0 表示未覆盖，短横线表示 Memora 未返回该文件。

| 方案 | ignore 中文 /75 | ignore 英文 /75 | 合计 /150 | TinyDB 中文 /8 | TinyDB 英文 /8 |
| --- | ---: | ---: | ---: | ---: | ---: |
| baseline 原文词法及结构证据 | 34 | 60 | 94 | 1 | 8 |
| dict 加查询词典 | 46 | 60 | 106 | 6 | 8 |
| expand 加离线索引 | 37 | 60 | 97 | 7 | 8 |
| offline 词典与离线索引 | 46 | 60 | 106 | 7 | 8 |
| dense 原文词法与向量 | 51 | 63 | 114 | 8 | 8 |
| hybrid 向量加词典 | 47 | 63 | 110 | 8 | 8 |
| rerank 在 hybrid 上加 BGE | 50 | 62 | 112 | 8 | 8 |
| all 全开 | 50 | 62 | 112 | 8 | 8 |
| Auggie | 43 | 53 | 96 | 8 | 8 |

ignore 0.4.35 是开发回归集，旧版手写映射和规则在此前的 977d248 词法实验中为 126/150。本次删除了特定词义、按序号扫描 Rust 调用链、FIFO 特判和旧题训练的行级加分。仍使用原有结构分析、测试意图、预算和排名权重。新方案在旧题上的损失值得继续跟踪。默认策略依据本轮消融选择，未在新仓库再次独立验证。

Auggie 的 ignore 列沿用[历史记录](../retrieval.tsv)。[TinyDB 题目](tinydb.tsv)由实现者核对源码后编写，首次对照前固定，英文和中文成对，只有 8 个独立问题。TinyDB 列为实际 Auggie 1.3.1 MCP 的 codebase-retrieval，等待索引完成后取响应的 8K 前缀。原始云端响应不入库。新样本只能说明这几题的证据覆盖，不能推断整体优劣、Top 1 或回答正确率。

## 复现

使用 Python 3、tiktoken 和本地构建。ignore 仅取发布包的 src、tests。TinyDB 取 PyPI 的 tinydb-4.8.2.tar.gz，SHA256 为 `f7dfc39b8d7fda7a1ca62a8dbb449ffd340a117c1206b68c50b1a481fb95181d`。两者分别在空目录建立单提交 Git 快照，脚本校验树。向量方案使用 18885 上的 Qwen3-Embedding-0.6B-Q8_0，1024 维、last pooling。重排使用 18886 上的 bge-reranker-v2-m3。复测前确认服务可用，运行时服务故障会自动降级。脚本仅在显式选择 auggie 时将固定的公开 TinyDB 树交给已登录的 Auggie。

```sh
cargo build --locked --no-default-features --features cli
script=eval/evidence/budget/task/ablate.py
python3 "$script" "$IGNORE" dict ignore-dict.tsv
python3 "$script" "$TINYDB" dense tiny-dense.tsv --tinydb
python3 "$script" "$TINYDB" auggie tiny-auggie.tsv --tinydb
```

## 内置词典

使用 skywind3000/ECDICT 的 bc015ed2e24a7abef49fc6dbbb7fe32c1dadaf8b 版本，保留[上游 MIT 许可](../../../../crates/code/data/ECDICT-LICENSE)。生成器校验源文件 SHA256，提取计算机义项和高频词，按多组复合词中的共同词头推导补充词义。43,795 个中文词条，压缩后 332,910 字节。多义词和分词歧义可能引入噪声。重新生成只需上游 CSV 和 zstd。

```sh
python3 scripts/build_code_dictionary.py "$ECDICT/ecdict.csv" > words.tsv
zstd -19 -qf words.tsv -o crates/code/data/zh-en.tsv.zst
```
