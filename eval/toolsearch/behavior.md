# Explaining behavior from numbered source

Keep this optional. On Llama 3.1 8B Q4_K_M, full answers rose from **63/96 to 68/96** on the 48 development questions and **6/16 to 12/16** on eight blind behavior questions. The new-set gains came from llama.cpp. Ollama gained one and lost one. The same eight tasks on two backends are paired observations, not 16 independent questions.

| Backend | Set | Complete | Requests | Median seconds |
|---|---|---|---|---|
| llama.cpp | Previous 48 | 31 → 33 | 134 → 122 | 3.65 → 2.12 |
| Ollama | Previous 48 | 32 → 35 | 222 → 222 | 7.24 → 4.64 |
| llama.cpp | Blind 8 | 1 → 7 | 25 → 16 | 9.94 → 6.03 |
| Ollama | Blind 8 | 5 → 5 | 32 → 32 | 14.41 → 11.96 |

One complete candidate report (Ollama 6) had 126 words. Also enforcing the limit gives 67/96 on previous tasks. No complete blind report exceeded 120 words. Timings overlap on shared hardware, include contention and exclude a generation failure missing its elapsed time. No controlled latency conclusion.

### Where the improvement came from

- On blind tasks, requested source anchors were present in 15/16 baseline and 16/16 candidate reports. The anchor check requires the correct symbol and every nontrivial source coordinate from the held-out function, ignoring blank lines, comments and delimiters. Correct explanations rose from 6 to 12. Restricting to the 15 pairs with both sets of anchors gives **6 → 11**. All four remaining misses had the necessary source.
- llama.cpp gained 6, 13, 16, 24, 33, 41 and 45 on previous tasks, losing 14, 26, 32, 43 and 47. On blind tasks it gained 49, 50, 52, 54, 55 and 56 and retained 51. The other blind task, 53, failed in both arms.
- Ollama gained 13, 24, 31, 32 and 41 on previous tasks and lost 23 and 47. On blind tasks it gained 50 and lost 55. It still missed the scan on 49 and the compound condition on 53.
- Across 112 candidate turns, 67 projected complete source. All 67 began with the same MCP arguments as their respective baselines. The other 45 had unchanged content grades. On 25 projected Ollama turns more calls from the same model batch followed the source. Those scored 16 → 19, including all three Ollama losses. The eight Ollama turns with source last scored 8 → 8. These groups differ in question mix. This observation motivates a separate test of how to present multiple responses together.

### Verification

Real local llama.cpp b12973 and Ollama endpoints, temperature zero, 512 output tokens, one new Memora stdio connection per question. Both arms use the three code tools plus tool.search, and only code.def, code.explain, code.neighbors and code.impact are delegated. The existing eight-request limit includes the single optional core search. No permissions, tool definitions, model prompts or server implementation changed.

The 224 scored turns were generated separately. Four earlier llama.cpp development probes on existing tasks 19, 24, 47 and 41 were excluded. No blind retries. Replayed all scored turns against fresh MCP connections, checking the messages, final request, tool records, answers or failure and reports. The projection preserved 451 lines across 73 function bodies. Four indexed signatures start after a leading modifier. Audited 641 citation rows for valid coordinates and source text where present, and 106 edges against the index including resolution, confidence and all 32 explicit columns. These checks do not verify prose. Python tests and MCP smoke passed. No full Rust or Desktop rerun for this client-only change.

A final formatting-only fix removed a dangling word after inline paths. Replaying all 112 candidate turns with the final client changed only that word in three reports (both backends on 45 and Ollama on 55). Scores, model requests, references and calls were unchanged. The per-turn word counts use the final rendering.

## Reading the misses

The merged baseline includes #119. The historical #124 experiment used an earlier checkout. Both arms here used main at 4a7b43e and the same indexes. Compare the [paired turns](behavior-8b.tsv) instead of subtracting numbers from that earlier report.

- **Correct code, wrong inference.** On 14 llama.cpp saw the two alternatives for emptiness but denied the full-retain case. On 49 it initially interpreted a scan across positions as a prefix check. The continuous view fixed 49 for llama.cpp, while Ollama still missed the loop. Neither model handled the combined threshold on 53. Comments about percentages are only approximations of the expression.
- **Wrong thing explained.** On 19 and 20 llama.cpp emitted JSON resembling another tool call despite having the relevant source. Both still failed. On 24 both candidates correctly named the assigned field rather than confusing it with the enclosing method. On 13 both identified the resulting selection.
- **Competing evidence in one batch.** On 23 Ollama's output switched from a correct delegation with extraneous material to a false relationship between same-name methods. The selected method body was followed by separate reader and writer results. On 55 an additional result for the serializer contained an exception handler. Ollama incorrectly inferred that absence of a configuration method always raises that exception. Presence of other evidence is observable, but causality needs an isolated batch experiment.
- **Report loss.** On 45 the previous renderer dropped the return clause from the candidate generation along with a path. The baseline generation only described tool use. The new report keeps the return clause. The inline attribution filter is heuristic. It can leave awkward wording. Use the retained raw answer and original rendering when reviewing scores.
- **Other gaps.** Implicit questions without a unique source, incomplete bodies, and graph-only queries retain the previous strategy. For example, the two-hop questions can still lack a second hop. This experiment does not repair missing retrieval.

### Manual decisions

Keep combined report grading and count the 120-word constraint separately. The offline labels are evaluation artifacts only. Exact expressions may come from the citation table, but a field list alone does not explain behavior. A correct headline followed by a contradicted branch or an invented type fails. On 32 llama.cpp invented a vector for the changes field. On 43 speculation about the unseen return type of sys_tags remains a miss. On 47 exiting and returning an error are different outcomes. On 52 Ollama also saw the callee's HTTP request and error handling, so those details are supported. On 56 llama.cpp's baseline reversed a call relationship. One llama.cpp baseline generation on 50 failed with a backend format error. It remains in the denominator.

## Design and controls

The change lives in the optional evaluation client. The server, model configuration, tool descriptions and questions do not change. The new flag requires the existing focused projection. The client does not read a repository, retrieve an answer key, infer the expected return value, or dispatch an additional tool. There is no instruction or example in the projected result.

1. Begin with a successful in-budget host search already selected by the focused client. Match the task to observed symbols and definition coordinates. Preserve the old path if the search is stale, the reference is ambiguous, or the task requires a graph.
2. Use only complete functions with matching start, end and line count within the existing short-source limits. For multi-function requests require at least two matched definitions. Present each file and symbol once followed by contiguous numbered source, including blank lines and indentation. This replaces the combined tool metadata and repeated path prefixes in that tool result. The host records only the selected evidence from this projection.
3. Offer no tools on the next completion. Other requests in the **same assistant batch** still follow the usual validation, authorization and eight-call limit. Their outputs can follow the source in the model context. No extra model pass or retry.
4. Preserve the raw generation and the previous renderer's explanation. Before rendering the candidate, remove inline file attributions matching an observed path so that a useful sentence can survive citation filtering. The model's own line numbers never populate the source table. This operation cannot prove a statement true.

The projection, stopping rule and rendering change are evaluated together. A gain is a combined-answer improvement. Correctly interpreting individual statements is a separate manual judgment. A record with `projected=0` followed the existing path. `attribution_changed` compares the two renderings of the same generated text. `bytes` sums recorded model-facing result bytes for MCP calls, excluding local duplicate notices. It is not a measured token count.

## Blind protocol

[Draw and grading plan](behavior-plan.md) committed at 76d3337 before client edits. The candidate was frozen at 1a93a18 before opening the [eight questions](code-behavior.tsv) and their source keys. Both SHA-256 checks matched. Seed 12738714307740037336. The sampler uses indexed source structure, with two small functions per new repository. These tasks are intentionally narrower than open-ended repository questions. The prompts include file and function, with no tool guidance or expected behavior. Review was manual with access to both outputs. Only the new questions were held out during development.

| IDs | Checkout | Decisive behavior |
|---|---|---|
| 49–50 | C05 clap 33c305e | contains_char checks the encoded bytes at successive positions and returns false on no match. required_unless_present pushes a converted ID into the list and returns self. |
| 51–52 | C06 GitHub CLI 583af3e | scopesSentence quotes and joins scopes and appends the suffix only for workflow on enterprise. GetRuns builds the repository runs path and delegates with the limit, returning runs and error. |
| 53–54 | C19 jackson-core 2b53cce | _checkNeedForRehash requires the outer half-size guard and either the shifted spill threshold or over 80% load. withObjectFieldValueSeparator reuses this for an equal separator and creates a new instance otherwise. |
| 55–56 | C30 Keras ec67b76 | _serialize_fn serializes callables and passes other objects through. _add_existing_weight delegates tracking of the supplied weight. |

## Reproduction

Use the [previous checkouts](sites.md), the four above, and a loopback endpoint. Prepare a separate directory with the four new indexes named C05.db etc. Only the offline draw needs them. The probe builds its own index. Keep logs local.

```bash
python3 eval/toolsearch/draw_behavior.py "$INDEX_DIR" "$SOURCE" "$OUT" 12738714307740037336 C05 C06 C19 C30
cmp "$OUT/code-behavior.tsv" eval/toolsearch/code-behavior.tsv
for mode in "" "--source-view"; do
  for suite in "" "--fresh" "--transfer" "--audit" "--report-tasks" "--holdout" "--sites" "--behavior"; do
    python3 -B eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" \
      --staged --compact-results graph --grounded --citations --verify-citations \
      --render-evidence --focus-evidence $mode $suite > "$OUT/${mode:-base}-${suite:-original}.jsonl"
  done
done
python3 -B -m unittest discover -s eval/toolsearch
```

## Review audit

We compared saved model inputs, raw answers, rendered explanations and cited statements. This was a second reading by the same reviewer, with prior results known. The new questions were held out during development. Grading was not independently blinded.

Of 224 turns, 223 produced answers. The citation reviewer recorded zero edits and its text matched every raw answer. The renderer uses the raw answer directly. It can still omit sentences or change their subject when removing attributions. There is no model rewrite after generation.

| Question and backend | Evidence and raw answer | Effect on the report grade |
|---|---|---|
| 14 llama.cpp | A full retain satisfies the second alternative of the OR. The candidate explicitly denied this. | Incorrect before and after rendering. |
| 23 Ollama | The source returns setStrictness(Strictness.LENIENT). The candidate named the reader and writer as targets. | Incorrect even with a correct citation. The baseline names the right target amid unrelated examples. |
| 47 both | With options set the function calls errorExit. The only explicit return is nil. Both baseline answers incorrectly said it returns an error, then explained the actual branch. | Rendering removed the false opening from both baselines. Penalizing those two raw claims alone lowers previous-task baseline scores from 63 to 61. The candidates conflate return with exit or support with enablement. |
| 45 llama.cpp | The candidate described a slice, with a path in the same sentence. | Re-rendering that same generation with the previous filter drops the outcome. This gain involves both generation and rendering. |
| 49 Ollama | The loop checks successive suffixes. The candidate tests only the initial prefix. | Missing iteration in both raw and rendered answers. |
| 53 both | A half-full guard gates a shifted spill threshold or an 80% load check. | Neither candidate accurately explains the nested test. |
| 55 Ollama | The candidate correctly describes both local branches, then asserts a guaranteed exception in the serializer. The extra source shows a handler. | Rendering drops the callee subject and worsens attribution. The unsupported claim already exists in the raw answer. Crediting only the local branches would add one candidate pass. |
| 56 Ollama | The candidate correctly identifies tracking, then asserts it is necessary for export. The file path alone cannot prove necessity. | The primary score credits the local operation. Rejecting this extra rationale lowers the candidate to 11/16. |

These are individual sensitivity checks, not a new aggregate rubric. All four blind misses have the required citations, and none is a length failure. On previous tasks enforcing the word limit also removes one candidate pass on 6 (Ollama). The TSV records content grades separately from word counts. A future evaluation should score raw behavioral claims separately from the user-visible report and have an independent reviewer adjudicate unsupported context.

The [batch isolation experiment](batch.md) compares raw answers and final reports separately on these 56 tasks and eight new questions.
