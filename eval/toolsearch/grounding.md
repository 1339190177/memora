# Llama 3.1 8B symbol selection and repeat calls

This is an opt-in client experiment on main at 7a3c755, including #110 and #111. Production server behavior and the original [staged probe](staged.md) defaults are unchanged.

## Design

The model sees the same user message, no system message, and the same three code tools plus tool.search. The server still requires a host grant, successful discovery on this connection and valid target arguments. The client never invents delegated calls, rewrites model arguments or copies repository text into a tool schema.

- After the first eligible successful query the client may spend **one of the eight requests** on code.search. The search key comes from the question after removing the shared benchmark preamble. Prefer a qualified member, a filename stem, a code identifier or a method name, falling back to the first sentence. Skip an already matching query. Skip discovery without a callable result or with a standalone explicit identifier in the question.
- Append a separate question_matches field to that tool result. It contains at most three indexed candidates, each with up to fourteen numbered source lines clipped to 200 characters. Prefer a matching owner and co-located methods. These are untrusted search hits. Model-visible evidence can still be incomplete or irrelevant.
- Track the tool name and exact JSON arguments with sorted object keys for a single turn. A changed file, offset, symbol or handle is a different request. A repeat of a successful request gets a local reference to the earlier request number and no further tool list on subsequent completions. Already generated sibling calls in the same batch still share the budget. No cached result or new grant is returned. An expired handle is also suppressed until a fresh context lookup. Authorization denials remain retryable.

## Reproduction

Use the pinned checkouts and loopback runtimes in [the preceding experiment](staged.md#reproduction). For both llama.cpp and Ollama, run the following with their respective ports.

```sh
for suite in "" "--fresh"; do
  python3 eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" --staged --compact-results graph $suite
  python3 eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" --staged --compact-results graph --grounded $suite
done
python3 -B -m unittest discover -s eval/toolsearch
```

The runner uses new stdio connections and isolated project databases. The 8 [original questions](code-questions.tsv) and 6 [fresh questions](code-fresh.tsv) use the same preamble. No examples, gold answers or tool hints are added to model messages. The supplemental request is a host action and is explicitly marked in the trace. Keep raw answers local.

## Fresh grading anchors

Require the requested behavior, repository-relative paths and line numbers. Source locations below use the fixed snapshots.

| Task | Checks |
|---|---|
| 1 | Axios lib/core/dispatchRequest.js definition 17, calls 35, 52, 66, rejection guard !isCancel(reason) at 65 |
| 2 | Axios lib/helpers/isAbsoluteURL.js definition 10, optional scheme before two slashes at 14, accepts protocol-relative URLs |
| 3 | GsonBuilder.java disableHtmlEscaping 579, escapeHtmlChars = false at 580, returns this |
| 4 | GsonBuilder.java serializeNulls 237, sets serializeNulls true and returns this |
| 5 | Helix helix-core/src/transaction.rs Transaction::invert 535 delegates at 536 to ChangeSet::invert 292, selection None |
| 6 | Helix helix-core/src/transaction.rs ChangeSet::is_empty 350, empty list or exactly one full-length retain at 351 |

## Results on 7a3c755

Llama 3.1 8B Q4_K_M, same weights on llama.cpp b12973 with Jinja and Ollama, temperature 0. Both arms used staged discovery and compact graph results. The table compares baseline with the final opt-in client. Each cell is baseline → final.

| Runtime | Tasks | First target / attempted | Sent (including host) | Exact repeats sent | Complete answers |
|---|---|---|---|---|---|
| llama.cpp | Original 8 | 2/7 → 6/7 | 41 → 27 | 8 → 0 | 2 → 2 |
| llama.cpp | Fresh 6 | 1/6 → 2/4 | 28 → 22 | 7 → 0 | 0 → 0 |
| Ollama | Original 8 | no attempts | 56 → 48 | 15 → 0 | 0 → 0 |
| Ollama | Fresh 6 | no attempts | 42 → 30 | 15 → 0 | 0 → 0 |

[Per-task scores](grounding-8b.tsv) include base, first and final. The original set informed the choice to skip discovery supplements for standalone identifiers. The six additional questions were fixed before testing. First records the selected protocol before inspecting fresh failures. On that pass llama.cpp matched 1/4 first targets on fresh questions and Ollama sent three redundant searches there. We then retained the owner in qualified searches and tracked host searches for deduplication. We reran original 6 and fresh 5–6 on both runtimes, plus fresh 1–3 on Ollama. Other candidate rows reuse the first traces. Final is exploratory, with no independent holdout left. We replayed all 56 baseline and final traces against real stdio, checking prompt equality against the task files, four initial tools, sent arguments, generated host events, error status and projected byte counts. Replay does not regenerate answers.

- First target compares the first delegated symbol to the requested method name. Accept either relevant method on multi-method tasks and require the correct owner if supplied for apply, invert and is_empty. A path or dotted string that fails symbol lookup gets no credit. A name match alone does not establish definition resolution. A dash means no attempt.
- Sent counts all MCP tools/call requests including errors and 22 final host reads. Accepted counts non-error responses, including empty searches. Delegated counts non-error nested calls. Duplicates count exact repeats sent within a task, including errors. Blocked counts local interceptions. The model still proposed 40 blocked repeats. Earlier termination can also remove opportunities for useful follow-ups.
- Complete uses manual grading against the [original rubric](code-retrieval.md) and anchors above. Only original 2 and 8 on llama.cpp passed. On original 7 the client retrieved all four edges but the model called the direct caller depth two. On fresh 5 it named both definitions and the correct selection but omitted the delegation line number. On fresh 6 the first symbol changed from Menu::is_empty to ChangeSet::is_empty, then generation failed. Ollama often issued invalid handle reads and never dispatched a delegated call.
- Provider errors (including malformed arguments) count as incomplete. Three llama.cpp cases failed in each arm. Infrastructure 503s during startup were retried. Median elapsed seconds for turns returning answers were 18.69 → 18.48 on llama.cpp and 22.66 → 19.69 on Ollama. Runs shared local resources and isolated per-repository indices. Single observations cannot establish a speedup.

The reduction from 167 to 127 requests includes host work. Zero repeated requests describes client enforcement on these traces. Neither model reliability nor answer accuracy is established by this metric. Keep this out of production defaults. The next useful measurement is whether the final answer preserves individual source locations and edge depths when the retrieved evidence already contains them.
