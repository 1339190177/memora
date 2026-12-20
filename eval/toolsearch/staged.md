# Staged code tools for Llama 3.1 8B

This experiment changes the model-facing schemas in a client that controls each completion. Memora at e9adcb3 still exposes code.search, code.context, code.read and tool.search initially. A client that caches those schemas unchanged will not get this behavior automatically.

## Protocol

1. Show required fields on the three code tools. Show only a query on tool.search with four exact code read names from the host grants. The model chooses a name. The catalog is restricted to these reads for this probe.
2. Forward the model's request intact. Only an exact match in both the returned full schemas and callable list can change the tool.search schema. Present the callable name and required fields as data. The next schema requires call and arguments.symbol. No example values are inserted into results.
3. When the selected read returns definitions in multiple files, show the paths as data and require the model to provide both symbol and file for the follow-up. Never place repository paths in the tool description or schema. The model chooses the path.
4. Keep four names visible while tools are enabled. No implicit execution, argument repair, extra retrieval or permission fallback. The server still checks host grants, connection-local discovery, argument types and scope. Each turn uses a fresh MCP process.

This deliberately narrow client focuses on one delegated target per turn. It omits pagination, optional filters and free-form discovery from the model-facing view. It may get stuck on the wrong target or repeat successful requests. The model can still use the other three tools. This is an evaluation fixture, unsuitable as a general default.

## Reproduction

Use the snapshots and manual rubric in [code retrieval](code-retrieval.md). Place the checkouts under one directory as R05 (Gson ee61e3f), R07 (Axios 751133e) and R09 (Helix e69292e). Use a local OpenAI-compatible endpoint serving llama3.1:8b with native tool support. For each backend run both commands with its loopback port.

```sh
cargo build --locked
python3 eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT"
python3 eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" --staged
python3 -m unittest discover -s eval/toolsearch -p test_staged.py
```

The [eight prompts](code-questions.tsv) are identical to the prior benchmark. No system message, tool instructions in user text or gold data were supplied. The protocol is conveyed through normal tool metadata and results. Both modes use temperature 0, 512 tokens per completion and at most eight requests. Staged mode also requests serial calls. The CLI emits JSON lines for manual review. Keep these local as model answers may contain repository data.

The [per-task results](staged-8b.tsv) count accepted MCP requests including empty results. Discoveries are successful queries, callable pages contain at least one authorized read, and delegated calls are successful invocations through tool.search. Definitions include ambiguous and irrelevant matches. Repeat calls count individually. Completion requires all requested evidence including exact line anchors. Provider errors count as incomplete. Each backend used the same Q4_K_M weights. The llama.cpp run used b12973, Jinja, a 16384-token context and one slot. The Ollama run used its installed model template. These exploratory runs reuse the same tasks during development. No held-out accuracy or timing claim is warranted.

## Evidence and limits

The llama.cpp run on question 8 followed this sequence without client-side argument rewriting.

| Step | Observed behavior |
|---|---|
| Discovery | The model requested code.explain through tool.search. The server reported it as callable. |
| Lookup | The model submitted buildFullPath as the symbol. The result had five definitions across the source tree and generated bundles. |
| Selection | The model supplied lib/core/buildFullPath.js in the file field. It repeated this scoped request three times in total. |
| Answer | The model cited lib/helpers/isAbsoluteURL.js at call line 17 and lib/helpers/combineURLs.js at call line 18, both with confidence 1.0. |

On question 2 the same scoped lookup returned callers in lib/core/Axios.js at 187, lib/adapters/http.js at 222 and lib/adapters/xhr.js at 85. The llama.cpp answer mixed in generated bundles and definitions. The Ollama answer listed the correct three functions but omitted the required call lines. Neither earned full credit. On question 7 llama.cpp selected a generated bundle after an empty lookup. A request can pass protocol checks without retrieving the right evidence.

Earlier exploratory runs showed the model copying a literal symbol placeholder from a sample call. This version returns field names only. In a separate trial without the file selection step, llama.cpp returned generated definitions instead of outgoing edges on question 8. The staged trial is a combined change to tool metadata, discovery responses and the parallel-call setting. It does not isolate individual effects.

## Paired results

| Runtime | Mode | Accepted / sent | Tasks with delegation | Delegations returning definitions / accepted | Complete |
|---|---|---:|---:|---:|---:|
| llama.cpp | Initial | 25/38 | 0/8 | — | 0/8 |
| llama.cpp | Staged | 40/40 | 7/8 | 11/15 | 1/8 |
| Ollama | Initial | 4/35 | 0/8 | — | 0/8 |
| Ollama | Staged | 35/56 | 0/8 | — | 0/8 |

Ollama found a callable target on questions 2 and 7 but never delegated. llama.cpp hit an output format error on question 1 in both modes, after some valid requests. Metal compute failures during concurrent experiments were discarded and affected runs restarted. The final 32 traces were replayed against the real stdio server to check the client projection. No additional model trials are counted from that replay.
