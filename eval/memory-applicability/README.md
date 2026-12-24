# Memory applicability regression

This suite checks that default memory recall separates review state from working-tree applicability.

The executable cases live in [`crates/runtime/tests/memory_applicability.rs`](../../crates/runtime/tests/memory_applicability.rs) and [`crates/code/tests/drift.rs`](../../crates/code/tests/drift.rs). Run them with:

```sh
cargo test -p memora-runtime --test memory_applicability --locked
cargo test -p memora-code --test drift --locked
```

| Case | Expected result |
| --- | --- |
| Anchored symbol body changes, including uncommitted edits | Default `memory.recall` and hooks withhold the stale record. `explain`, `verify`, `withheld`, and lifecycle metadata still show why. |
| Comment-only, whitespace-only, or unrelated function edits in the same file | A symbol-anchored memory stays `current` and remains eligible for default recall. |
| Approved memory with empty `loci` | Applicability is `unchecked`, not code-verified `current`. |
| Query with no lexical overlap | Recall returns an empty `selected` list. |
| `Revoke` followed by `scan` of the same source text | The revoked fingerprint stays revoked and does not re-enter active recall. |
| Two equally scored memories | The higher memory id ranks first. |
| Legacy raw-text `body_hash` after index refresh | Unchanged code stays `current` and selected until a real body edit. |
| Python `return` moved into an `if` block | The symbol-anchored memory becomes `stale`. |
| Sole symbol deleted, file left comment-only | The memory becomes `stale` and is withheld. |
