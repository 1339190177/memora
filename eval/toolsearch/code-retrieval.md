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

## Grok 4.7 High through Cursor Agent CLI

[Per-task calls and discovery queries](grok-agent.tsv) cover the [same eight prompts](code-questions.tsv) and two Chinese paraphrases of the graph tasks. The baseline was 19c7615. The candidate includes main through 7a3c755 plus the schema, error and function opening changes here. Main advanced during the run. Each row represents one fresh model turn.

| Build | Original tasks | Chinese variants | Successful MCP calls | Discoveries | Successful delegations |
|---|---|---|---|---|---|
| Baseline | 7/8 | 2/2 | 52/56 | 5 | 8 |
| Candidate | 8/8 | 2/2 | 58/58 | 4 | 6 |

Run Cursor Agent CLI 2026.12.04-3564be9 with `agent -p --model grok-4.7-high --output-format stream-json` in an empty workspace per task. Use a fresh copy of the indexed database, a separate Memora home and the grants above. Configure the workspace MCP server as `memora`, restrict the CLI to the four entry tools and four approved graph tools and check each stream for unrelated calls. A setup run discovered the server but the CLI rejected all eight attempts before they reached MCP. Explicit per-tool permissions in the temporary CLI config resolved this. Server approval alone was insufficient.

Count stdio `tools/call` requests, including server errors marked with `!`. Exclude the client's own schema lookup. The sequence shows delegated target names in place of the wrapper. The initial server list contained four tools on every turn. No shell, file or web retrieval appeared in the scored streams. Grading checks the required source anchors and behavior as above, separately from verbosity. Task 6 included long code blocks. The eight-call cap was reached on candidate tasks 3, 4 and 6. Runs overlapped and include CLI startup. These same-task retests measure regression coverage only.

- **Helix, task 5.** The baseline found both definitions and the selection rule. It cited the debug assertion at line 270 but never received the required input invariant at line 144. The candidate reported both. Replaying all 20 baseline code.search requests returned identical parsed results after removal of opening_lines. Two of the three task 5 searches gained the missing assertion. The first was “Helix core compose transactions change sets” with limit 10. Total UTF-8 search result text grew from 278,223 to 285,903 bytes (+2.8%).
- **Arguments.** Tasks 4 and 6 exceeded the default 8192-byte navigation budget with 12000-byte excerpts. Tasks 7 and 9 supplied path_rules without a committed revision. All four recovered. Neither mistake recurred in the final run. An intermediate schema-only trial on tasks 4 and 6–10 also attempted a denied code.edges delegation on task 8, then recovered with code.neighbors. No grant changed.
- **Graph.** Compare against file-qualified code impact and code explain. Both language variants recovered four explicit_import edges at lines 18, 222, 85 and 187, and two outgoing calls at lines 17 and 18 with confidence 1.0 each. Grok used English discovery queries in both languages. The Chinese variants test end-to-end behavior with Chinese prompts. They do not directly measure Chinese keyword matching or embedding fallback.

### Chinese graph prompts

9. 只用绑定仓库的 Memora MCP，禁止使用终端、文件系统、网页、其他服务或代理。最多调用 8 次。我要改 Axios 的 lib/helpers/combineURLs.js，怕漏改上游。按当前工作区索引往回追两层，排除打包产物。逐条列出谁调谁、相对路径、调用行号和图里记录的解析方式。
10. 只用绑定仓库的 Memora MCP，禁止使用终端、文件系统、网页、其他服务或代理。最多调用 8 次。准备重构 Axios 的 lib/core/buildFullPath.js，想确认当前索引里 buildFullPath 直接依赖哪些函数。请给出每个调用的目标文件、调用行号、解析置信度，忽略 dist 下的副本。
