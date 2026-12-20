# Llama 3.1 8B and source evidence

## What changes

Graph neighbors now carry the one-based traversal depth. On indirect paths, `via_id` points to the previous symbol in the traversal. In an upstream walk that symbol is the callee. Downstream it is the caller. The line belongs to the caller in both cases. This records the path selected by the existing traversal, which can deduplicate multiple paths to the same symbol. The report's top-level depth remains the traversal limit. Both working-tree and committed graphs expose the fields.

`code.read` retains the authorized interval's start, end and byte offsets. `page_start` gives the line containing the first byte of this page, which can start mid-line. Handle, file visibility, content digest and UTF-8 checks still run before returning source.

The model experiment additionally enables `--citations` in the evaluation client. It keeps the [grounded probe](grounding.md) short form for supplemental matches during graph discovery. Definition discovery and ordinary search or context supplements receive cited source. For source results it uses:

- The first three search hits, with up to six neighbors per direction. Up to 32 nonblank lines per hit carry path and line together. Long lines are clipped at 200 characters. Function opening lines use their own coordinates even if the matched snippet begins much later.
- The existing compact navigation projection and page-relative numbering from the server, leaving pagination cursors intact.
- The previous single-definition explain view. A resolved impact report shows call evidence only. Unresolved endpoints and older reports without hop metadata fall back to the original report. Discovery, errors and ambiguous results pass through the existing staged client.

These lossy projections are opt-in. They can omit non-call impact evidence, source lines, navigation entries and alternative hits. Repository content stays in tool results. No tool description, user question or system message was added to coach answers. No extra request, permission or post-generation answer edit was introduced.

## Paired procedure

Baseline is the merged #114 at 538a988 including #112 and #113. Rebuilt the indexes for Axios 751133e, Gson ee61e3f and Helix e69292e, with an isolated home and database per project and a new stdio server per turn. Each runtime used its own loopback endpoint, temperature 0, 512 output tokens, the same Llama 3.1 8B Q4_K_M weights and a maximum of eight MCP requests including any host supplement. Initial tools were code.search, code.context, code.read and tool.search. The explicit delegate list remained code.def, code.explain, code.neighbors and code.impact.

The previous [eight](code-questions.tsv) and [six](code-fresh.tsv) prompts are unchanged. The [six additional tasks](code-transfer.tsv) were fixed before the baseline. All use the same generic preamble. Run the current probe on both binaries with the same checkouts. Use the baseline binary without the citations flag.

```sh
for suite in "" "--fresh" "--transfer"; do
  python3 eval/toolsearch/code_probe.py "$BASE" "$SOURCE" --port "$PORT" --staged --compact-results graph --grounded $suite
  python3 eval/toolsearch/code_probe.py "$NEXT" "$SOURCE" --port "$PORT" --staged --compact-results graph --grounded --citations $suite
done
```

## Manual scoring

Require all requested behavior, symbols, repository-relative paths and numeric lines. A source quotation without its requested line number is incomplete. The rubric follows [the original tasks](code-retrieval.md) and the [second set](grounding.md#fresh-grading-anchors). The six additional checks are:

| # | Source and expected behavior |
|---|---|
| 15 | Axios lib/core/buildFullPath.js, buildFullPath calls isAbsoluteURL at 17 via explicit_import |
| 16 | Axios lib/helpers/combineURLs.js, combineURLs definition 11, fallback baseURL at 14 |
| 17 | GsonBuilder.java, setPrettyPrinting at 514 delegates to setFormattingStyle with FormattingStyle.PRETTY at 515 |
| 18 | GsonBuilder.java, disableJdkUnsafe at 838 sets useJdkUnsafe false at 839 and returns this at 840 |
| 19 | Helix helix-core/src/transaction.rs, Transaction::with_selection at 551 stores Some(selection) at 552 and returns self at 553 |
| 20 | Same file, Transaction::changes_iter at 725 delegates to self.changes.changes_iter() at 726 and ChangeSet::changes_iter at 492 returns ChangeIterator::new(self) at 493 |

Both Gson tasks require gson/src/main/java/com/google/gson/GsonBuilder.java. Task 15 requires identifying the calling symbol independently of its filename.

## Results

[Per-turn results](citations-8b.tsv) compare base → new. Complete counts manually verified content including requested locations. The next column additionally requires at most 120 whitespace-delimited words. Errors stay in the denominator. Durations are median seconds among turns that produced answers. Processes overlapped with other runs and local tests, so timing is descriptive only.

| Runtime | Set | Content complete | Also within limit | MCP requests | Generation errors | Seconds |
|---|---|---|---|---|---|---|
| llama.cpp | previous 14 | 2 → 3 | 2 → 2 | 49 → 46 | 3 → 1 | 13.13 → 10.08 |
| llama.cpp | additional 6 | 0 → 1 | 0 → 1 | 23 → 22 | 2 → 0 | 7.36 → 18.59 |
| Ollama | previous 14 | 0 → 0 | 0 → 0 | 78 → 78 | 0 → 0 | 20.09 → 12.17 |
| Ollama | additional 6 | 0 → 0 | 0 → 0 | 29 → 29 | 0 → 0 | 12.87 → 5.19 |

Total projected result bytes across 40 turns per arm fell from 514,119 to 224,081. This sums result_bytes for sent calls including the host component, excluding local repeat notices and model messages. Exact repeated MCP requests stayed at zero under the existing interceptor. Ollama never dispatched a nested tool. The two runtimes used independent local clients, not Codex Desktop.

- On llama.cpp, tasks 2 and 8 retained full credit. Task 6 gained both definition coordinates (525 and 322), empty success and wrong-length failure, but ran to 151 words. Task 19 gained the complete path and all three lines. It described storing the supplied selection and returning self without spelling out the Some wrapper. Requiring that literal wrapper would remove the gain. On task 15 the answer gave the correct path, line and resolution but only named the caller in the filename.
- Task 7 remains incomplete. The model saw four explicit edges with depth, site, caller, callee, resolution and confidence. It returned the four sites and resolutions but omitted caller names and still mixed depths. A presentation change alone cannot guarantee graph reasoning.
- On Ollama task 19 the evidence explicitly labeled line 553 as self and 554 as the closing brace. The answer attributed self to 554. On task 1 the model found the definition and slice but incorrectly required the URL to lack a query string. These are concrete examples of errors after retrieval.

### Selection and verification

This is exploratory. The initial llama.cpp projection expanded every discovery supplement. On task 7 the model then stopped at an ambiguous lookup. We tried keeping discovery compact, which restored the resolved call but lost useful location detail for task 19. The selected rule keeps graph discovery compact while showing source for definition queries. The additional set informed this decision, so it is no longer a blind holdout.

We compared split direct/indirect arrays, sentence forms and two compact column orders on prior tasks 6 and 7. Split arrays lost the first hop in the answer. A sentence form repeated edges and introduced confusing destination locations. The selected site-first rows recovered task 6 with unambiguous definition lines. No task IDs or expected answers participate in projection.

Final llama.cpp scores use the site-first runs for tasks 6 and 7, compact discovery runs for 12 and 13, and the original cited traces elsewhere. Ollama uses one cited run per task. We replayed all 80 scored traces through fresh MCP connections, checking the original questions, initial four tools, sent requests, errors and projected lengths. All 40 candidate traces reproduced the model-visible server results exactly, including the host projections. Replay does not regenerate model answers. No independent replication or evidence of a general accuracy gain is claimed.
