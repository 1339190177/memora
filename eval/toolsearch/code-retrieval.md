# Natural code retrieval after #74

[Per-turn results](code-retrieval.tsv) compare main at ff9c72f with the named callback and MCP changes in this branch. The [original eight prompts and grading references](https://github.com/phodal/memora/pull/74) are unchanged. Use fresh indexes for Axios 751133e, Gson ee61e3f and Helix e69292e. Run one fresh stdio connection per task with `mcp --agent codex --code` and repeated `--allow-tool-call` for code.def, code.explain, code.neighbors and code.impact. Expose only the initial four schemas. Prompts restrict retrieval to Memora and eight calls without naming tools or explaining delegation.

| Model | Complete | Successful MCP requests | Successful delegated calls | Median wall time |
|---|---|---|---|---|
| Codex Desktop default gpt-6.3-astra | 8/8 | 18/19 | 3 | 21.99 s |
| Qwen4-35B-A3B UD-Q4_K_M | 4/8 → 6/8 | 38/42 → 37/42 | 0 → 2 | 13.30 → 13.26 s |
| Llama 3.1 8B Q4_K_M | 0/8 → 0/8 | 0/56 → 4/35 | 0 → 0 | 6.66 → 5.27 s |

Codex used the Desktop 0.179.0-alpha.5.1 bundled app-server with ephemeral threads. Its table row covers the candidate only. Only tasks 2 and 7 were rerun on main. Local models used OpenAI-compatible tool calling via llama.cpp (Qwen, reasoning off) or Ollama (Llama), temperature 0 and 512 tokens per completion. The local harness drops tools after eight calls. Sent counts exclude attempts blocked by the harness. Successful requests include empty results. Discovery counts include repeated queries. One trial per case, different runtimes and overlapping workloads limit timing comparisons. The changes were tested together before a behavior-preserving reorder of term insertion.

Manual scoring requires all requested locations and behavior. Extra references can still be inaccurate. For instance Qwen got the requested definition and slice lines on task 1 but misnumbered the guard.

- Task 2 checks the actual source. Codex went from one of three sites in eight requests (53.80 s) to all three in one code.search (22.88 s). Qwen also gained this task. Reindexing adds lib/adapters/http.js:222 and lib/adapters/xhr.js:85 alongside lib/core/Axios.js:187.
- Task 7 grades the indexed graph, which grew from two to four production edges including lib/core/buildFullPath.js:18. Codex recovered from a rejected path filter and used code.impact twice. Qwen searched for “call graph” and invoked code.explain for combineURLs and buildFullPath through tool.search. Both returned all four edges with explicit_import.
- Qwen gained task 4 with the correct Gson registration and reversal lines (753 and 880). It exhausted the budget on task 3 and lacked recorded confidence on task 8 after a denied graph.traverse request. Codex used code.explain on task 8.
- Llama still mixed discovery with delegation, supplied unsupported fields and occasionally emitted text instead of a tool call. No permission or argument checks were relaxed.

A separate paired file ranking replay on R061–R080 with supplementation off and on showed the same changes in each mode. Hit@1 rose from 5 to 6, Hit@5 from 13 to 14 and Hit@12 from 14 to 15 out of 20. R061 entered at rank 1 from outside the first 12. R067 slipped from 7 to 8 and R073 from 2 to 3.
