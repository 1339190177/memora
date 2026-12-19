# Semantic diff and impact evaluation

This harness measures Memora's entity-level semantic diff, incremental invalidation, and real-commit `commit` / `diff` / `impact` queries against `phodal/memora`.

```sh
cargo build --locked
python3 scripts/eval_graph.py
```

The script writes `eval/graph/last-run.json` with:

- fixture precision and recall from `crates/code/tests/semantic_diff.rs`
- full index versus single-file incremental refresh latency on this repository
- latency, resolved callers, tests, provenance breakdown, and error counts for recent `main` commits and the Phase 1-4 refactor commits

The fixture suite is also part of `cargo test -p memora-code --locked`.
