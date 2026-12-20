# Focused client evidence on Llama 3.1 8B

Keep this optional. Across backends the original set went from 30/64 to 34/64 and the blind set from 6/16 to 10/16. The blind gains all came from explaining short functions (4/8 → 8/8). Direct graph questions stayed at 2/8. Excluding the test-only caller case 34 gives 6/14 → 10/14 overall on the blind set. The original Ollama regressions make a default rollout premature.

| Runtime | Questions | Complete reports | MCP requests | Median seconds |
|---|---|---|---|---|
| llama.cpp | Original 32 | 12 → 19 | 111 → 92 | 8.42 → 5.67 |
| Ollama | Original 32 | 18 → 15 | 171 → 175 | 9.33 → 8.21 |
| llama.cpp | Blind 8 | 1 → 4 | 22 → 20 | 4.55 → 3.87 |
| Ollama | Blind 8 | 5 → 6 | 33 → 33 | 7.96 → 6.28 |

All passing reports also fit 120 words. All 160 generations were replayed using their recorded model turns. Checked 372 reference rows for valid source coordinates and matching text when quoted, plus 76 edge rows for the callee on the indicated line and destination file existence. These checks cannot establish completeness or validate behavior. Four baseline llama.cpp generation errors and zero candidate generation errors contribute to the difference. Excluding the four pairs with generation errors gives 36/76 → 40/76 across both sets and backends.

### Paired changes

**llama.cpp** gained 11, 14, 17, 18, 23, 26, 29, 30 and 31 on the original set. Three of those gains (11, 26 and 31) replaced generation errors. On 14 the same emptiness condition was finally explained correctly. On 23 the client selected the builder and the answer supplied the correct delegation. On 30 the prose explains the flag and builder return, and the assignment row supplies its exact value. On 24 the prose still calls the method name a flag despite the correct assignment. Lost 6 (a description of tool usage instead of the two outcomes) and 19 (a JSON pseudo-call despite the complete body).

On blind tasks llama.cpp gained 33, 37 and 39, retaining 35. On 33 the model identifies the returned adapter and nextCallAdapter delegation, with arguments in the source row. On 37 it identifies a package reference, with the exact lookup expression in the row. All four graph answers were incomplete.

**Ollama** gained 23, replacing the JsonReader body with GsonBuilder. Lost 10 and 16 because ambiguity between Axios sources and distribution copies suppressed previously useful supplements. On 18 the renderer discarded a sentence containing both a location and a correct builder return. On 26 the model only listed the two initializer expressions. Under the prose rule this is incomplete. Accepting a code-only list would make the candidate 16/32. No nested calls succeeded on Ollama in either arm. On the blind set Ollama gained 33 by dropping an unsupported null-return claim and retained 35–39. Both arms failed 34 and 40.

Keep this experiment opt-in. A better next test would separate owner qualification from early stopping and distinguish production files from duplicate bundles before deciding to abstain. Preserve behavior clauses when dropping mixed citation sentences. On the graph side, test whether multiple call sites per caller survive the whole pipeline. Both baseline traces for 40 already lacked line 194 in the MCP responses even though both sites were in the index.

## Method

See the [34 original failures](failure-analysis.md), [pre-registered draw and rubric](holdout-plan.md) and [per-turn grades](focused-8b.tsv). Baseline b50b518 (#120) and candidate 95ccde6 used the same real Memora stdio executable and isolated project indexes. No server changes. Each generation had a new connection. The two local runtimes overlapped within each arm. These are observations on shared hardware, with no controlled latency claim. Medians omit failed generations lacking an elapsed time. All failures count against accuracy. The CSV-style TSV columns distinguish unsuccessful MCP requests (`errors`) from failed generations (`failed`). A blocked repeat did not reach the server.

- Llama 3.1 8B Q4_K_M, same weights on llama.cpp b12973 and Ollama, temperature 0, 512 output tokens. Each question ran once per backend per arm. No retry for credit, system message, tool hint, additional user message or injected solution. No Codex Desktop run. This evaluates the optional reference client.
- Initial tools remain code.search, code.context, code.read and tool.search. Only code.def, code.explain, code.neighbors and code.impact were explicitly delegated. Discovery grants nothing. At most eight MCP calls including at most one host code.search. The host never synthesizes a nested call. Default projection and server policy are unchanged.
- The opt-in client uses English syntax to recognize a named operation and qualify a member with a stated owner. It can use the existing host lookup after successful discovery on behavior tasks. It refuses ambiguous single-function supplements and can close the model tool list for a complete short exact function in the search results. This does not establish repository-wide uniqueness. A direct graph lookup can preserve edges from a unique matching hit. The report uses the same question key and still requires observed definitions.
- The old 32 prompts are a development set. Only the eight [new prompts](code-holdout.tsv) were blind to implementation. They were drawn before development and opened after the candidate commit. Both hashes matched the plan. The same evaluator manually graded both arms with access to the outputs. This is a small, template-based holdout biased toward short bodies and unique names. No independent human grader. The two runtimes are paired observations on the same questions.
- A unit test after freezing caught a missing plural in the graph-intent regex (`who directly calls`). The final fix preserves the frozen classification for all 40 prompts. The final client was also checked by replaying the saved model responses over fresh MCP connections, comparing the messages, final request payload, calls, blocks, answer or failure, review and report.

## Blind anchors

Draw seed 11667940953063567013. Use the original [three snapshots](citations.md#paired-procedure) plus the four below. For graph tasks require all matching production call sites and resolutions. The test flag in the database is imperfect. On 34 the only indexed caller is in a test file. Keep the question and require an explicit, supported empty production set. An insufficient-evidence notice alone fails. No replacement draw.

| ID | Repository | Required evidence |
|---|---|---|
| 33 | R06 Retrofit 10014c2 | retrofit/src/main/java/retrofit2/Retrofit.java 277–278, callAdapter delegates to nextCallAdapter(null, returnType, annotations) |
| 34 | R06 | ProtoConverterFactory.createWithRegistry, no production callers. Only ProtoConverterFactoryTest.setUp at src/test/.../ProtoConverterFactoryTest.java line 80 |
| 35 | R08 date-fns 5c1adb5 | src/locale/sk/_lib/formatDistance/index.ts 76–77, lowercaseFirstLetter lowercases the first character and preserves the suffix |
| 36 | R08 | getDaysInYear calls isLeapYear at src/getDaysInYear/index.ts 32, explicit_import |
| 37 | R10 Cargo 5da2858 | src/cargo/ops/tree/graph.rs 147–148, Graph::package_for_id returns the corresponding package reference via self.package_map[&id] |
| 38 | R10 | md_parser calls join_url at crates/mdman/src/lib.rs 85, local_scope |
| 39 | R12 Caddy 4d6370b | modules/caddypki/ca.go 381–382, CA.storageKeyRootCert joins the CA prefix and root.crt |
| 40 | R12 | ServerType::Setup calls tryDuration at caddyconfig/httpcaddyfile/httptype.go 193 and 194, go_package for both |

## Reproduction

Run from repository root against each local endpoint with the source checkouts under their Rxx IDs. To reproduce the draw, use a separate directory containing the four indexed databases named R06.db etc. The draw writes questions and anchors there. Keep raw traces local.

```sh
python3 eval/toolsearch/draw_holdout.py "$INDEX_DIR" "$SOURCE" 11667940953063567013
python3 -B -m unittest discover -s eval/toolsearch
for mode in "" "--focus-evidence"; do
  for suite in "" "--fresh" "--transfer" "--audit" "--report-tasks" "--holdout"; do
    python3 -B eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" \
      --staged --compact-results graph --grounded --citations --verify-citations --render-evidence $mode $suite
  done
done
```

The [follow-up on duplicate sources and repeated call sites](sites.md) retests all 40 prompts and a separate holdout.
