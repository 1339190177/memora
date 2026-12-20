# Source disambiguation and repeated calls

The focused client improved from **44/80 to 54/80** complete answers on the previous 40 tasks across both local backends. It recovered **three of the four Ollama regressions** from #122. On eight blind tasks, all 16 candidate reports contained the requested source or graph evidence. Ten also met the complete-answer rubric. Both arms used the same questions without tool hints.

| Backend | Tasks | Complete | MCP requests | Median seconds |
|---|---|---|---|---|
| llama.cpp | Previous 40 | 23 → 27 | 112 → 110 | 6.12 → 4.81 |
| Ollama | Previous 40 | 21 → 27 | 208 → 214 | 13.48 → 9.95 |
| llama.cpp | Blind 8 | 0 → 4 | 32 → 21 | 10.31 → 7.33 |
| Ollama | Blind 8 | 0 → 6 | 21 → 24 | 5.08 → 6.76 |

[Paired results](sites-8b.tsv) include per-question requests, host searches, successful delegates, tool errors, blocked repeats, elapsed seconds, visible words and grades. All complete reports fit 120 words. The small holdout deliberately targets weaknesses in the previous client. The two runtimes share weights and questions.

- **llama.cpp** gained 6, 36, 38 and 40. **Ollama** gained 6, 10, 16, 18, 22 and 40. No previous pass was lost. Both recovered the two calls from ServerType::Setup to tryDuration in caddyconfig/httpcaddyfile/httptype.go at 193 and 194. Both are at column 18 with go_package resolution and confidence 0.9.
- On Ollama 10 and 16 the library source survived competing distribution copies. On 18 the client preserved the builder return while removing the unverified location. On 26 the report now retains an introductory sentence, but the answer still lists only initializer expressions. Under the same strict rule as #122 it fails. Accepting code-only lists would lift both Ollama scores by one (22 → 28). On 28 the direct lookup did not yield a unique selected root. Ollama still made zero successful nested calls. Its gains came through core tools and client selection.
- Both runtimes passed every blind graph question (0/8 → 8/8 combined), including all six observations on true same-caller repeats. The four duplicate-name questions had correct source anchors in 8/8 candidate reports (baseline 0/8) but only 2/8 fully correct explanations. Excluding the overload question gives 8/14 complete blind answers across both runtimes.
- Replayed all 192 frozen runs over fresh MCP connections. Also replayed all 96 final candidate traces including the two replacement comparison answers, checking model-visible messages, last request, calls, blocks, answer, review and report. Checked 459 final citation rows against source coordinates and quoted text where present. Checked all 100 graph rows against indexed caller, callee, paths, line, resolution and confidence, including all 16 explicit columns. These checks cannot certify model prose.
## What changed

- Working-tree search still ranks one adjacent definition per direction. Verify the endpoint and any forwarding or declaring files for **each** site before including it. Keep the primary `call_line`, resolution and confidence. For repeated calls the additive `call_sites` array includes the primary and the other indexed sites, each with its line, column, resolution and confidence. Columns distinguish multiple calls on one line. Single-site responses omit the array.
- Working-tree graph traversal records repeated sites only under their actual predecessor, still visiting a node once. Use stable IDs to distinguish overloads with the same path and display name. The legacy `line` field remains. This does not enumerate every possible graph path. Historical revision queries and the index schema are unchanged.
- The optional focused client uses explicit file paths with symbol names. In the absence of a path it prefers one source candidate over test and build copies. Multiple real source matches still block automatic selection on single-target questions. Intentional comparisons can retain siblings. The client expands typed calls for reports without trusting model arrows or locations. When a direct question starts with discovery, the existing single host search may supply the exact root. This can reduce successful delegated calls while still returning more evidence.
- No new grants, schema hints, system message, tool instructions or rewritten model arguments. The server still advertises code.search, code.context, code.read and tool.search in this mode. Only code.def, code.explain, code.neighbors and code.impact were granted. At most eight MCP calls including at most one host search.

## Independent holdout

[Draw and grading plan](sites-plan.md) committed at 92dfd9f. Seed 1635888184642913424. Eight [questions](code-sites.tsv) from four repositories outside the previous 40. Both hashes matched. The model received the existing unmodified preamble and a question. Keys stayed outside the inference process. Cases favor short functions, explicit paths and small indexed caller sets. This tests two targeted failures. It cannot estimate accuracy on arbitrary repositories.

| IDs | Checkout | Duplicate name and return | Direct sites in the index |
|---|---|---|---|
| 41–42 | R01 psf/black f03ee11 | src/black/lines.py 130, 132. Line.is_import checks a nonempty line and its first leaf | Line.contains_multiline_strings in src/black/linegen.py 945 and 946, heuristic |
| 43–44 | R02 python-poetry/poetry 21ffd99 | src/poetry/utils/env/system_env.py 50–51. SystemEnv.get_supported_tags materializes sys_tags() into a list | get_package_vcs_properties_from_path in src/poetry/repositories/installed_repository.py 132 and 149, heuristic |
| 45–46 | R03 ClickHouse/clickhouse-cpp 0fb4835 | clickhouse/columns/array.h 295–296. Slice wraps the array slice for begin and size | Type.CreateIPv6 in clickhouse/columns/ip6.cpp 12 and 18, receiver_type |
| 47–48 | R11 junegunn/fzf e352b68 | src/options_no_pprof.go 6–10. initProfiling exits on a profiling request and otherwise returns nil | parseInfoStyle in src/options.go 1821 and 2037, go_package |

The sampler grouped by caller display name and path. **46 has two overloads**, with separate indexed IDs at lines 11 and 17. Retain the question and report the three true same-caller cases separately. The heuristic links in 42 and 44 establish what the index reports, without proving dispatch at runtime.

For the new tasks the offline checker compares the definition and exact source expression coordinates, or the complete caller, callee, site, destination and resolution multiset. It cannot judge prose. Manual review uses the [combined answer rule](focused.md), with both arms visible to the reviewer. On 41 neither explanation covers both nonempty and first-leaf checks. On 43 both describe supported tags but speculate about the unseen sys_tags return type. Neither gets strict credit. On 45 and 47 llama.cpp lost its explanation while Ollama correctly explained the slice and profiling behavior. The table alone cannot pass a behavior task.

## Runtime and validation boundaries

#122 at 44815f1 and the frozen candidate at 0471fd1 ran on the same 11 freshly indexed checkouts using a separate stdio process per task, each with an isolated project database. The [same 40 prompts](focused.md) and eight new prompts ran on both llama.cpp b12973 and Ollama, locally, using the same Llama 3.1 8B Q4_K_M weights, temperature 0 and 512 output tokens. Checks compare the final request with the immutable prompt and confirm a single user message. No Codex Desktop or cloud model was used.

- During overlap of local inference servers the baseline Ollama process logged a Metal out-of-memory error. It returned no content and made zero calls for original tasks 14–40. Those 27 infrastructure failures were archived and replaced by fresh runs on one shared Ollama endpoint. A partial answer for 13 remains a miss. The two Ollama clients queued requests on the same endpoint. Latencies include queue time and overlapping hardware usage. They cannot establish a speedup.
- After freezing, review identified the overload issue in 46. The graph walk now keys CALLS by stable identity, covered by a separate C++ test. That question had reached the client via search, where distinct IDs were already separate. No blind output was used to tune prompts, ranking, model responses or scoring keys. A change to the original comparison case 5 restored same-name siblings. Only that original task received two additional live candidate runs (one per backend) after the correction. Both still failed the length invariant. The results use those final runs. The frozen and final complete counts are identical.
- Plugin Eval's benchmark command requires a Codex plugin or skill. For this Python MCP client its static analyzer identified complexity in the renderer. Splitting source rows, graph selection and formatting reduced its longest function from 64 to 44 lines. The overall static grade on the six edited client files did not change. Static text estimates include offline source files, so they are unsuitable as measured model tokens. Runtime grades here come from actual MCP traces.
- Ran the workspace Rust tests, rustfmt, workspace Clippy with warnings denied, Python unit tests and scripts/check_mcp.py. No UI or historical snapshot evaluation. The experimental client remains opt-in.

## Reproduction

Run from the repository root with the 11 snapshots under their Rxx IDs. Use the [previous seven snapshots](focused.md) and the four above. Use a separate index directory containing the four new code-index databases named R01.db etc. The draw writes the two files in that directory. For the baseline use the #122 executable and client from 44815f1, copying in the new TSV and suite selector only. Use separate client and server installations per arm. Keep response logs local.

```bash
python3 eval/toolsearch/draw_sites.py "$INDEX_DIR" "$SOURCE" 1635888184642913424
cmp "$INDEX_DIR/code-sites.tsv" eval/toolsearch/code-sites.tsv
for suite in "" "--fresh" "--transfer" "--audit" "--report-tasks" "--holdout" "--sites"; do
  python3 -B eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" \
    --staged --compact-results graph --grounded --citations --verify-citations \
    --render-evidence --focus-evidence $suite > "$OUT/${suite:-original}.jsonl"
done
python3 eval/toolsearch/check_sites.py "$INDEX_DIR/keys.txt" < "$OUT/--sites.jsonl"
```

The [numbered source experiment](behavior.md) retests these 48 tasks and eight blind behavior questions.
