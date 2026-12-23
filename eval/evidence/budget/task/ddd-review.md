# Versioned task evidence: DDD review and compatibility replay

## Frozen functional review

Run on the candidate, with no model, provider account, or cloud evaluator:

```sh
cargo test --locked --test task_context pinned_ddd_review_cli -- --nocapture
```

The fixture creates a separate Git repository with frozen commit dates. On the macOS arm64 run, base was `b0ec96bc79900121f0ac423f59e19a9421a750ea` and changed HEAD was `04e91fb49de844eaa4ff333ebedc766ae72737f9`. It **runs** the same Rust assertion on both versions. It passes at 100 cents and fails after changing the cap to 500 cents. The actual review CLI retrieves exact implementation, direct caller/test, ADR rule, approved rule relation, semantic change, and approved historical decision. The approved name-derived relationship remains a hypothesis and is not a compliance verdict.

| Final caps (bytes / tokens) | Bytes / tokens observed | Result |
| --- | ---: | --- |
| 65536 / 2048 | 5959 / 1965 | Both protected pairs, change and approved decision |
| 65536 / 4096 | 6315 / 2093 | Both pairs; additional source/history fit |
| 65536 / 8192 | 6315 / 2093 | Same as 4K |
| 4096 / 2048 | 3857 / 1280 | Both pairs, change and approved decision; incidental evidence omitted |

The receipt measures complete serialized compact responses; opaque handle sizes and tokenizer boundaries can slightly change observations. The tests assert the actual constraints and required evidence, not the sampled counts. A terminology-only query ("Customer reimbursement ceiling") also retrieves the exact committed implementation in the forward direction. Negative controls cover rename-only, unrelated homonym, stale committed ADR, revoked rule endpoint, dirty checkout and wrong HEAD. MCP stdio checks separately cover the pinned input contract, isolation and handles.

## TinyDB developer regression

Compare exact #222 (`98d03348e0628bff538560806bc30f0b42cadddc`), candidate legacy, the expanded opt-in draft (`b10324f`) and the candidate compact code-only response. The expanded draft is an evaluation executable, not a second public protocol. All captures use lexical MCP on the same public single-commit [TinyDB 4.8.2 tree](structural.md): `9b652b09fb1a19940470fa86f34910ae0b859cd9`. The 8 existing prompts each have an English and a Chinese form; the replay compares all 48 masks per arm. It checks each returned source line, no duplicate coordinates, and the complete byte/token budgets. This is a **developer regression**, not a blind holdout.

```sh
uv run --no-project --with tiktoken==0.14.0 python \
  eval/evidence/budget/task/versioned_probe.py /path/to/tinydb-4.8.2 \
  --base /path/to/222-memora --expanded /path/to/expanded-draft-memora \
  --candidate /path/to/candidate-memora --stage-trace \
  --out /tmp/memora-tinydb-versioned.tsv
```

Build and save all executables from separate checkouts with separate Cargo target directories, to avoid measuring a stale executable. `versioned_probe.py` starts a fresh local database and a warm stdio MCP process per arm, strips ambient `MEMORA_*` settings, and outputs per-query masks and measured response lengths. The opt-in envelope carries provenance metadata and should not be presented as a byte-identical replacement.

### Observed outcome

Mac Studio, darwin/arm64, debug CLI, `tiktoken 0.14.0`. The candidate legacy mode retained all 48 exact source hit masks from #222. The expanded draft initially scored 6/16, 10/16, 15/16; charging its whole envelope while selecting ranges recovered one 2K case. Compact sharing recovered three more complete observations without losing an expanded-arm location:

| Cap | #222 legacy | Candidate legacy | Expanded draft | Candidate compact |
| ---: | ---: | ---: | ---: | ---: |
| 2048 | 9/16 | 9/16 | 7/16 | 8/16 |
| 4096 | 13/16 | 13/16 | 10/16 | 12/16 |
| 8192 | 15/16 | 15/16 | 15/16 | 15/16 |

Representation and ordering matter separately. Re-encoding the **same returned compact coordinates** as expanded v1, without retrieval or ranking, costs a median **627 / 1317.5 / 2277** additional tokens at 2K/4K/8K; it exceeds the same cap in 16 / 16 / 15 requests. A preliminary compact run that let cheaper serialization change which whole functions received priority lost one prior 2K hit, although it retrieved a different one. The final implementation plans function priority once on canonical costs; it extends the verified prefix using the compact budget without rotating the native tail twice.

The complete misses still different from #222 are `tiny06zh` at 2K (`11→00`) and `tiny04zh` at 4K (`111→000`). Native code-only stage traces show **both are ranked, then budget-omitted**. There are also two incomplete-mask losses relative to legacy: `tiny04en` at 2K (`110→000`) and `tiny03en` at 4K (`10→00`), also after ranking. Compact recovers `tiny02en` at 2K and `tiny04en` and `tiny07en` at 4K relative to the expanded draft; `tiny05en` recovers one line but remains incomplete. All masks at 8K matched.

The opt-in contract is **not** ready to replace low-budget legacy retrieval. For the remaining misses, test the marginal cost of a smaller independently verified range versus the whole leading block, keeping implementation/test and rule/evidence variety. Set that gate on fresh held-out cases; do not tune to these prompts or increase the cap to hide loss.

## Before claiming better Agent answers or lower spend

Keep a separate, frozen holdout. Run three arms (raw repository discovery, shared plain-text brief, versioned Memora), with the same model, permitted local tools and source commits, independently in cold and warm conditions. Record returned evidence and actual answers separately. Score exact rule/implementation/test, false citations, abstention on no-answer requests, and completeness against independent labels. Record model/endpoint/tokenizer, uncached and cache-hit/billed tokens, index cost, elapsed time and tool calls. Keep cost and traffic authorization separate from this lexical replay. The tests above are not evidence of live answer quality, throughput, concurrency isolation, or cloud cost savings.

## Follow-up after #227: pre-pack coverage and memory lifecycle

This is an independent single-line fixture, not a TinyDB ranking adjustment. On the same tracked `pier_receipt_guard` source, 8192 bytes returned the code while 1024 bytes could not materialize its only ranked line. Before the fix both this tight match and a truly absent identifier reported `no_match`. The native MCP smoke now verifies these states and the count-only stderr trace:

| Fixture | Ranked → materialized lines | Public code state | Pre-pack omitted lines | Final omitted candidate items |
| --- | ---: | --- | ---: | ---: |
| Known identifier, roomy | 1 → 1 | `available` | 0 | 0 |
| Same identifier, tight | 1 → 0 | `budget_limited` | 1 | 0 |
| Absent identifier | 0 → 0 | `no_match` | 0 | 0 |

The line count represents positions in the ranked working-tree sequence, not candidate intervals. The versioned code-only preview prices the extra field before materialization. No ranking weights or legacy output fields changed.

With the merged #227 lifecycle logic, a separate approved long record initially contributes its exact byte passage. Removing its bound source file causes the real `missing` demotion; roomy recall still correctly explains and returns it, but the same query's 4096-byte recall returns competing approved records instead. Typed approved-memory uses that bounded selection and does not reinsert the demoted passage. Its previously built Domain IR projection does not bypass the knowledge-only boundary. This deliberately distinguishes ranking demotion from revocation.

The original 48 **legacy** TinyDB masks were replayed after #227 and remained identical to #222 (9 / 13 / 15 complete of 16 at 2K / 4K / 8K). The compact comparison above is from the preceding compact-wire change; the follow-up does not declare a new compact coverage gain.
