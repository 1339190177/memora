# Semantic diff and impact evaluation

This harness measures Memora's entity-level semantic diff, incremental invalidation, and real-commit `commit` / `diff` / `impact` queries against `phodal/memora`.

```sh
cargo build --locked --release
python3 scripts/eval_graph.py
```

The script prints a JSON report on stdout. Pass `--out PATH` to save a copy outside the tracked tree. The report includes:

- labeled fixture TP/FP/FN with computed precision and recall from `crates/code/tests/eval_metrics.rs`
- full index versus a real single-file function-body edit, including parsed/updated file counts
- release-build wall-clock latency for full index, single-file incremental update, `impact`, and cold/warm `commit 21905dd` plus `diff 21905dd~1..21905dd`
- latency, resolved callers, tests, provenance breakdown, and error counts for recent `main` commits and the Phase 1-4 refactor commits

Revision `commit` / `diff` skips `vendor/`, reuses unchanged parent blobs when rebuilding the head graph, and stores parse products in a content-addressed SQLite cache keyed by parser version, grammar, and blob SHA-256. `.ts` and `.tsx` keep separate cache entries.

The fixture suite is also part of `cargo test -p memora-code --locked`.
