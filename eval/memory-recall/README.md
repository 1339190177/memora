# Memory recall passage evaluation

The evaluation uses original messages and sessions from LOCOMO and LongMemEval-S. It stores each input record through `MemoryStore::propose` and a simulated approval, and queries the same `ContextEngine::inspect` used by the runtime. Gold evidence and answers are used only in offline evaluation. Production retrieval has no benchmark-dependent logic.

## Reproduce

Download the original public data locally from [LOCOMO](https://github.com/snap-research/locomo/blob/main/data/locomo10.json) and [LongMemEval-S cleaned](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned). Keep the datasets outside the repository. Freeze the previous 350 questions and an independent, disjoint set of 350 questions before building or evaluating a candidate.

```sh
python3 eval/memory-recall/prepare.py --locomo /path/to/locomo10.json \
  --longmemeval /path/to/longmemeval_s_cleaned.json --output /tmp/recall-eval
cargo build --release --locked --no-default-features --features local-model --example memory_recall_bench
# Start the same local Qwen3-Embedding-0.6B-Q8_0 on 19385 and BGE-reranker-v2-m3 on 18886.
MEMORA_BENCH_EMBEDDING_PORT=19385 target/release/examples/memory_recall_bench \
  /tmp/recall-eval/candidate-all.jsonl hybrid > /tmp/recall-eval/candidate.jsonl
```

The benchmark requests 10 parent records with a generous byte budget to measure Recall@10. The production MCP default remains 4,096 UTF-8 bytes. Each record is retained as an approved parent, and returned partial content includes UTF-8 source ranges. Use `qa.py answer` with retrieval JSONL input and `qa.py judge` with answer JSONL input, passing the same `--cases regression.jsonl blind.jsonl`, public `--longmemeval` file and local reader URL for both arms. `score.py` independently checks question ID coverage and joins paired outcomes. It reports parent evidence recall, local QA accuracy, exact match, token F1, response size and retrieval latency. This local QA judge is a proxy and has no independent validation.

### Input SHA-256 hashes

| Input | Hash |
| --- | --- |
| Regression | `a009a70782ca4a8699c4e9d79950eb700857a52fd915098af5466b0edacb9436` |
| Blind | `be7bd74cbb9122c417edcc6530e758d22fcbacad3abb7c515a3d8b4dcab13add` |
| Combined | `bf7ffbf892ad2c4c4f39b088f409d8f0a9513ecbcbc9b89009b7c038bb0ad393` |

The LOCOMO blind questions share the same ten conversations as the original sample, with distinct question IDs. The LongMemEval blind questions use distinct questions and corpora. The blind set was frozen before changing retrieval, and its scores were held until the implementation was fixed.

## Results

See [RESULTS.md](RESULTS.md), [paired per-question scores](scores.tsv), [summary](summary.json), [cold index timings](index-scores.tsv) and [answer-bearing turn diagnostic](marked-turn-summary.json). `marked_turns.py` reproduces the diagnostic against the original LongMemEval annotations.

## Index rollback

After passage indexing, the parent vector represents the first passage. Before serving semantic queries with a pre-passage release, run `memora embed` with that older binary for each affected project. Its indexer replaces the versioned long-record vectors with legacy 640-character prefix vectors. Rebuild again after upgrading to restore passage retrieval. Short records keep their original vectors.
