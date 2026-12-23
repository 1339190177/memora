# Versioned task evidence: DDD review and compatibility replay

## Frozen functional review

Run on the candidate, with no model, provider account, or cloud evaluator:

```sh
cargo test --locked --test task_context pinned_ddd_review_cli -- --nocapture
```

The fixture creates a separate Git repository with frozen commit dates. On the macOS arm64 run, base was `b0ec96bc79900121f0ac423f59e19a9421a750ea` and changed HEAD was `04e91fb49de844eaa4ff333ebedc766ae72737f9`. It **runs** the same Rust assertion on both versions. It passes at 100 cents and fails after changing the cap to 500 cents. The actual review CLI retrieves exact implementation, direct caller/test, ADR rule, approved rule relation, semantic change, and approved historical decision. The approved name-derived relationship remains a hypothesis and is not a compliance verdict.

| Final caps (bytes / tokens) | Bytes / tokens observed | Result |
| --- | ---: | --- |
| 65536 / 2048 | 6071 / 1992 | Both protected pairs, change and approved decision |
| 65536 / 4096 | 6556 / 2162 | Both pairs; additional source/history fit |
| 65536 / 8192 | 6556 / 2162 | Same as 4K |
| 4096 / 2048 | 3839 / 1265 | Both pairs, change and approved decision; incidental evidence omitted |

The receipt measures complete serialized compact responses; opaque handle sizes and tokenizer boundaries can slightly change observations. The tests assert the actual constraints and required evidence, not the sampled counts. A terminology-only query ("Customer reimbursement ceiling") also retrieves the exact committed implementation in the forward direction. Negative controls cover rename-only, unrelated homonym, stale committed ADR, revoked rule endpoint, dirty checkout and wrong HEAD. MCP stdio checks separately cover the pinned input contract, isolation and handles.

## TinyDB developer regression

Compare exact #222 (`98d03348e0628bff538560806bc30f0b42cadddc`) with candidate legacy and candidate versioned code-only requests. All captures use lexical MCP on the same public single-commit [TinyDB 4.8.2 tree](structural.md): `9b652b09fb1a19940470fa86f34910ae0b859cd9`. The 8 existing prompts each have an English and a Chinese form; the replay compares all 48 masks per arm. It checks each returned source line, no duplicate coordinates, and the complete byte/token budgets. This is a **developer regression**, not a blind holdout.

```sh
uv run --no-project --with tiktoken==0.14.0 python \
  eval/evidence/budget/task/versioned_probe.py /path/to/tinydb-4.8.2 \
  --base /path/to/222-memora --candidate /path/to/candidate-memora \
  --out /tmp/memora-tinydb-versioned.tsv
```

Build and save the two executables from separate checkouts with separate Cargo target directories, to avoid measuring a stale executable. `versioned_probe.py` starts a fresh local database and a warm stdio MCP process per arm, strips ambient `MEMORA_*` settings, and outputs per-query masks and measured response lengths. The opt-in envelope carries provenance metadata and should not be presented as a byte-identical replacement.

### Observed outcome

Mac Studio, darwin/arm64, debug CLI, `tiktoken 0.14.0`. The candidate **legacy** mode kept all 48 exact line-hit masks identical to #222. The opt-in typed response first scored 6/16, 10/16, 15/16; measuring the complete envelope when materializing code-only spans recovered one 2K case. The final opt-in replay was:

| Cap | #222 legacy | Candidate legacy | Candidate versioned |
| ---: | ---: | ---: | ---: |
| 2048 | 9/16 | 9/16 | 7/16 |
| 4096 | 13/16 | 13/16 | 10/16 |
| 8192 | 15/16 | 15/16 | 15/16 |

At 2K, complete masks lost were `tiny02en 111→011` and `tiny06zh 11→00`; incomplete `tiny04en` went `110→000`. At 4K, `tiny04en 111→110`, `tiny04zh 111→000`, and `tiny07en 111→100` lost full coverage; `tiny03en 10→00` and `tiny05en 01→00` also lost lines. All masks were identical at 8K. The last source-allocation changes touch only the versioned path; no legacy ranking change was made to chase these prompts.

The versioned contract is **not** ready to replace low-budget legacy source retrieval. The new fields add real cost and change which complete ranges fit. Equal 8K scores do not clear the 2K/4K regressions or demonstrate why every annotated line was lost. Keep legacy as the default, and use this as a gate for a later, separately verified packing change. Do not tune to these 16 observations or hide the loss by increasing the cap.

## Before claiming better Agent answers or lower spend

Keep a separate, frozen holdout. Run three arms (raw repository discovery, shared plain-text brief, versioned Memora), with the same model, permitted local tools and source commits, independently in cold and warm conditions. Record returned evidence and actual answers separately. Score exact rule/implementation/test, false citations, abstention on no-answer requests, and completeness against independent labels. Record model/endpoint/tokenizer, uncached and cache-hit/billed tokens, index cost, elapsed time and tool calls. Keep cost and traffic authorization separate from this lexical replay. The tests above are not evidence of live answer quality, throughput, concurrency isolation, or cloud cost savings.
