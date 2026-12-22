# 结构化检索与默认路径对照

在主线 d0aba06 和候选版本上，使用 release CLI、独立数据库、常驻 MCP 连接与词法检索。下表统计 2048 / 4096 / 8192 token 下完整返回所有标注行的请求数。Rust 使用 [ignore 回归集](../cases.tsv)，Python 使用 [TinyDB 回归集](tinydb.tsv)。每个问题有中英文两种表述。结果用于开发回归，尚未在盲测集验证。

| 组别 | Rust 共 150 次 | Python 共 16 次 |
|---|---|---|
| 主线 | 87 / 111 / 125 | 8 / 10 / 15 |
| 候选版本默认 | 87 / 111 / 125 | 8 / 10 / 15 |
| 开启结构化检索 | 38 / 50 / 68 | 6 / 7 / 13 |

默认路径与主线的 498 个响应逐条对比，命中位图、源码行数、非标注文件行数、token 数和字节数均一致。实验路径同时改变了查询扩展和证据选择，不能由这个对照推断单个模块的效果。脚本报告的非标注文件行占比可能包括相关上下文。需要完整的无关行标签时可使用独立函数合成集。

使用 Python 3 和 tiktoken，在下列目录运行。脚本校验单提交仓库的 Git 树，Rust 快照见[回归说明](../README.md)，TinyDB 使用 4.8.2 源码发行包，去掉顶层目录后提交全部文件。每次运行使用新的输出路径。

```sh
cd eval/evidence/budget/task
python3 -B structure.py "$IGNORE" "$BIN" default.tsv --baseline
python3 -B structure.py "$IGNORE" "$BIN" structural.tsv
python3 -B structure.py "$TINYDB" "$BIN" tiny.tsv --tinydb
python3 -B structure.py "$IGNORE" "$BIN" no-graph.tsv --disable GRAPH
python3 -B distractors.py "$BIN" synthetic.tsv
```

[词典构建脚本](../../../../scripts/build_code_dictionary.py)读取 skywind3000/ECDICT 的 bc015ed2e24a7abef49fc6dbbb7fe32c1dadaf8b 版 ecdict.csv 并校验 SHA256，输出中文到英语的 TSV。构建时用 zstd 压缩，随仓库保留[上游许可](../../../../crates/code/data/ECDICT-LICENSE)。词条生成只使用上游数据。
