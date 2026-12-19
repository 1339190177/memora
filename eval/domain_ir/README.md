# Domain IR 小模型验证

这个实验验证 Code Graph Evidence Card 到 Domain IR 候选的第一条链路。

模型只允许从输入卡片中的节点、关系和证据 ID 中选择。脚本会统计 JSON 可解析率、闭集校验通过率、证据绑定、精确率、召回率和延迟。结果不会写入 Memora 数据库。

## 运行

先启动 oMLX，并确保目录中存在两个模型。

```sh
omlx serve --model-dir "$HOME/.omlx/models" \
  --host 127.0.0.1 --port 18460 --api-key sk-omlx \
  --max-concurrent-requests 1 --memory-guard aggressive --headless
```

然后在另一个终端运行。

```sh
python3 eval/domain_ir/run.py --port 18460 --key sk-omlx
```

当前实验使用的 oMLX model ID 是 `Qwen3-0.6B-4bit` 和 `Qwen3-1.7B-4bit`。模型输出必须经过闭集校验，不能直接持久化为事实。

## 从真实 Code Graph 生成 Evidence Card

先为当前工作树建立临时索引。

```sh
tmp_dir=$(mktemp -d)
cargo run --quiet -- --project "$PWD" --db "$tmp_dir/memora.sqlite3" code-index
python3 eval/domain_ir/graph_card.py \
  --db "$tmp_dir/memora.sqlite3" \
  --project "$PWD" \
  --path crates/memory \
  --path crates/context/src/retrieval.rs \
  --output "$tmp_dir/card.json"
```

`graph_card.py` 只读取 `code_file`、`code_symbol`、`code_call`、`code_import` 和 `code_module`，并且将符号位置转换成稳定的证据 ID。它当前用于生成模型输入，尚未自动产生 gold claims。

## 当前范围

`cases.json` 只覆盖 Memory Governance 的五条人工标注事实。下一步应从 `code_symbol`、`code_call`、`code_import` 和 `code_module` 自动生成 Evidence Card，再将人工标注扩展到模块和调用边。
