# Selective evidence for batched 8B requests

Keep this opt-in. With all requested operations still subject to the same checks, Ollama saw 40,877 fewer bytes of recorded MCP result text (316,355 → 275,478 across 72 questions). The previous set gained one correct answer net. The new set was flat. Only two new questions triggered the search filter. [Per-turn scores and diagnostics](select-8b.tsv) use base for source view and trial for selective evidence.

| Backend | Tasks | Raw content | Final reports | MCP calls per arm | Errors per arm | Median seconds |
|---|---|---|---|---|---|---|
| Ollama 0.32.15 | Previous 64 | 27 → 28 | 39 → 40 | 220 | 35 | 4.75 → 3.54 |
| Ollama | New 8 | 5 → 5 | 5 → 5 | 21 | 1 | 4.30 → 1.82 |
| llama.cpp b12973 | Previous 64 | 34 → 34 | 48 → 48 | 152 | 0 | 3.76 → 3.00 |
| llama.cpp | New 8 | 5 → 5 | 6 → 6 | 16 | 0 | 2.23 → 2.95 |

Each comparison uses fresh generation on both sides. No generation failures. All 144 pairs had identical dispatched tools, arguments and error flags. All 72 llama.cpp raw answers were identical. The timing differences even on unchanged outputs preclude a reliable latency claim. Result bytes exclude local duplicate notices and are not token counts.

## What changed in the answers

- Ollama applied the selector to 18 searches across 12 questions. Of those searches 17 changed the displayed hits, going from 51 hits to 24 while retaining 39 indexed caller or callee rows. All 12 affected raw answers changed. No other raw answer changed. The affected previous set improved from 8/10 to 9/10 at both grading stages. New questions 66 and 70 stayed at 1/2.
- Gains on 43 and 49. The model explained conversion of sys_tags to a list without guessing its original type. It recognized scanning successive byte positions instead of just testing the prefix. On 24 it confused a method name with the flag it assigns, despite correct source. Both stages lost that point. The reports on 13, 56 and 62 passed in both arms. Those were losses under [full cancellation](batch.md).
- The final report can add correct graph answers. On the 64 previous tasks, 13 Ollama candidate reports passed despite a raw miss. On 55 the raw behavior passed while the report lacked a citation. The initial search returned the enclosing symbol without the exact nested definition. There was no terminal source projection to trigger the selector.
- Every candidate report on the new set included the target and decisive source lines. On 66 the raw answer must explain wrapping the receiver. The llama.cpp report had both serialization prose and the exact constructor expression. An invented hash map or broken attribution without a useful explanation failed. On 67 both models correctly distinguished strings in the detailed branches but also made a contradictory blanket claim about returning a string. Accepting the branches alone would add one report to each backend in both arms. On 68 the first matching elements matter. On 69 the original argument is doubled before the threshold test.
- Enforcing 120 words removes one previous raw pass from each baseline and one previous raw pass from the llama.cpp candidate. All passing reports fit. The two independently masked sheets contained 156 distinct raw answers and 145 reports. Exact matches carried forward 128 raw and 115 report judgments. The remaining 28 raw and 30 report outputs were reviewed separately.

## Separating formatting from evidence

On the 144 new candidate generations, reapplying the old prose selector changed only two explanations. On 13 llama.cpp a leftover attribution disappeared. On 5 Ollama one incorrect description displaced another. Neither grade changed. In a separate check on the saved #129 cancellation answer for 13, the old 64-word selection dropped the final selection outcome. The new selector retained the original statement that selection was None. The historical recovery is outside the fresh scores. This intervention can still lose context. On 66 a numeric attribution left a sentence fragment.

**Historical batch diagnostic.** Replayed the original #128 first assistant messages for 23 and 55 against the current release MCP binary. Both unfiltered final requests matched the archived payloads. Four additional Ollama completions were excluded from scoring. Unfiltered generations reproduced both wrong answers byte for byte. The selector preserved the eight and four dispatched calls respectively. On 23 the model identified setStrictness(Strictness.LENIENT) without inventing delegation to reader and writer methods. On 55 it explained both callable branches without transferring a helper's exception to the target. These cases did not reproduce the same batches in the fresh runs.

## Verification

The release build and scripts/check_mcp.py passed, as did 67 Python tests. All 288 traces replayed against real stdio with saved model messages. Checked 912 reference rows against source and 120 graph rows against the index. The 91 candidate source projections contained 96 functions and 563 numbered lines including ten first-line suffixes. The citation reviewer made zero edits. No Desktop or full Rust rerun.

## Scope

The baseline is merged #129 at fe355e5 with source view enabled and cancellation off. The candidate adds `--select-evidence` to the optional evaluation client. It is mutually exclusive with `--isolate-batch`, and requires `--source-view`. There are two changes.

1. Once the client has presented complete unambiguous source, narrow subsequent successful, fresh code.search results in that batch. Select the exact qualified name, file and line range before applying the three-hit limit. Drop competing same-name bodies. For other symbols retain direct indexed edges with matching endpoint name, file and in-range call site. A peer can contribute call lines and typed edges without contributing its entire implementation. The model and citation ledger receive the same filtered result. The original numbered source stays visible. A direct edge to a same-name symbol on the selected hit remains intact. Edge matching relies on the index and is not proof of runtime dispatch.
2. Within the existing 64-word explanation budget, give conditional statements and predicates about question terms priority, then restore sentence order. Strip simple numeric location clauses without deleting the predicate. This only selects existing prose. Model-supplied source coordinates do not enter the citation table. The filter is heuristic and cannot ensure all important sentences fit.

No extra searches or cancelled calls. The first response, earlier messages, other tool types, stale results, permission failures and graph-only requests keep the existing tool path. Unrelated material in those messages can still matter. The client makes no runtime use of task IDs, repository names, language-specific handling or scoring keys. The server and the default tool surface are unchanged. The four initial tools are code.search, code.context, code.read and tool.search. Explicit delegated grants remain code.def, code.explain, code.impact and code.neighbors. The eight-call cap includes the existing optional host lookup.

## Protocol

The [grading plan](select-plan.md) was committed at 2c91454. Code was frozen at fa5e02b before opening the [eight new prompts](code-select.tsv) and their source keys. Both hashes matched. The draw uses one short conditional and one small function with a call per checkout. It measures explicit-path behavior questions on a small sample. Recreate with `python3 eval/toolsearch/draw_behavior.py "$DB" "$SRC" "$DRAW" 79201326 C49 C27 C45 C18` using the indexed checkout directories below.

| Questions | Checkout | Decisive facts |
|---|---|---|
| 65–66 | tokio-rs/tracing 4609f22a | No dispatcher before initialization, otherwise unwrap the global reference into Some. Wrap self in SerializeFieldMap. |
| 67–68 | internetarchive/openlibrary 73e4b70a | Apply repr to strings only, pass other values through. Slide-toggle the first dropdown and toggle the up class on the first arrow. |
| 69–70 | sveltejs/svelte 092370b4 | Quintic easing splits at original t = 0.5 after doubling. Call the delete method with the map as receiver and key as argument, with no explicit return. |
| 71–72 | facebook/zstd e26126ca | Dispatch to 32-bit or 64-bit byte swap by platform width. Delegate context creation with worker count and default allocator. |

Use the [batch reproduction procedure](batch.md#reproduction) with this revision's release binary. Add `--select` after `--batch` in the suite loop. Use `--select-evidence` as the trial flag and no batch flag for the baseline. This run reused the previous indexes and freshly indexed the four new checkouts. Each question used a separate stdio MCP process. Both backends used the same Llama 3.1 8B Q4_K_M weights, native tools, temperature zero, 512 output tokens, unchanged user prompts and no system message. No retries for scoring. Times include overlapping workloads.

Raw and final outputs were masked separately using blind_review.py. Each unique output per task is scored once per sheet. Identical outputs from [the previous run](batch-8b.tsv) retain their grades separately for each stage. The raw pass scores requested facts and relationships without requiring correct coordinates. The final pass requires correct cited evidence and, for behavior questions, explanatory prose. Exact call tables can satisfy graph questions. The 120-word limit is tracked separately. Only the eight new questions were withheld during development. One reviewer scored both stages and may recognize prior outputs.
