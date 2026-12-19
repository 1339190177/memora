# Semantic diff and impact evaluation

This harness measures Memora's entity-level semantic diff, incremental invalidation, and real-commit `commit` / `diff` / `impact` queries against `phodal/memora`.

```sh
cargo build --locked --release
python3 scripts/eval_graph.py
```

The script writes `eval/graph/last-run.json` with:

- labeled fixture TP/FP/FN with computed precision and recall from `crates/code/tests/eval_metrics.rs`
- full index versus a real single-file function-body edit, including parsed/updated file counts
- before/after wall-clock latency for full index, single-file incremental update, `impact`, and `commit 21905dd`
- latency, resolved callers, tests, provenance breakdown, and error counts for recent `main` commits and the Phase 1-4 refactor commits

Revision `commit` / `diff` reads Git blobs in one `cat-file --batch` stream, parses files in parallel, and reuses a process-wide parse cache keyed by language and content digest. Unchanged files between the parent and the commit are not parsed again.

The fixture suite is also part of `cargo test -p memora-code --locked`.
