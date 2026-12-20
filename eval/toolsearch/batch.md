# Isolating parallel tool results for 8B

**Keep isolation opt-in.** It removed competing results in two historical failures and cut Ollama RPCs from 220 to 190. It also removed useful context. On the live paired runs Ollama lost one raw answer and two final reports overall. The [individual grades](batch-8b.tsv) use base for source view and trial for source view with batch isolation.

| Engine | Tasks | Raw content | Final report | MCP calls | MCP errors | Median seconds |
|---|---|---|---|---|---|---|
| Ollama 0.32.15 | Previous 56 | 24 → 24 | 36 → 35 | 206 → 177 | 35 → 20 | 4.03 → 2.72 |
| Ollama | Blind 8 | 3 → 2 | 3 → 2 | 14 → 13 | 0 → 0 | 8.72 → 4.62 |
| llama.cpp | Previous 56 | 30 → 30 | 44 → 44 | 136 → 136 | 0 → 0 | 3.87 → 2.50 |
| llama.cpp | Blind 8 | 4 → 4 | 4 → 4 | 16 → 16 | 0 → 0 | 4.36 → 6.38 |

The 256 fresh turns cover 64 questions on two backends and two arms. All 64 llama.cpp answers were unchanged. Its timing variation illustrates why these medians cannot establish a speedup. All 16 new-task reports per arm cited the correct target and decisive lines. Only one new Ollama task triggered isolation. The new set supplies little evidence about how frequently competing batches occur.

## Diagnosis

- In 11 Ollama turns the client cancelled 42 proposed calls, saving 30 actual requests (others could hit duplicate or budget guards). The terminal tool payloads shrank by 47,399 UTF-8 bytes net, counting local status messages. All 11 raw answers changed. Normalized message prefixes including proposed function names and arguments matched before cancellation. The other 117 paired answers were identical.
- On the 10 affected previous questions Ollama scored 8 → 8 raw and 8 → 7 final. On 43 the model stopped guessing that sys_tags returns a list. On 56 it added an unsupported claim that tracking is necessary for export. On 13 the raw answer correctly said selection was None. The renderer removed that sentence and left a confusing account of which object is returned. The reference table still contained the field. Crediting that table alone for this outcome would restore one report point. The report also exceeded 120 words.
- On 62 isolation removed a search containing the same definition and two other hits. The answer overstated the effect of markRaw on already reactive values. A skip flag does not establish a guarantee that all updates cease. On 49 the model still conflated scanning successive positions with a single prefix check. On 53 it still misread the nested threshold.
- The historical problem cases followed different paths in this live run. On 23 Ollama obtained the complete body with no pending calls and answered correctly in both arms. On 55 the initial query already matched the focused query. No additional host lookup ran. The search returned enclosing functions and no exact nested definition. Raw behavior was correct but the report lacked citations in both arms.
- **Separate diagnostic, excluded from scores.** Replayed the two saved #128 Ollama final generation requests for 23 and 55 against the current backend, once unchanged and once replacing just the later tool result contents with the cancellation status. The unchanged generations reproduced both old answers byte for byte. Removing the later results corrected the delegation to setStrictness(Strictness.LENIENT) and eliminated the unsupported NotImplementedError assertion respectively. These four completions used historical tool outputs. They do not measure live retrieval or generalization.
- A follow-up experiment could retain supporting evidence for the selected definition while filtering competing definitions. A complete body alone does not establish that every later result is dispensable.

## Grading and verification

The two grading passes used 139 unique raw answers and 126 unique rendered reports, with the mapping withheld until both score sheets were complete. Raw grades cover requested facts including graph resolution when requested, ignoring citation coordinates. The final pass includes references and can use the client's verified graph. For example, 13 previous Ollama candidate reports passed where the raw answer failed, largely from call tables. Do not compare these scores to the previous PR's combined rubric.

A bare statement that a flag is set does not identify it without a name or purpose. An exact expression in the table can supplement an explanation. Claims that a field merely exists on 59 and 60 miss a non-null or truthiness check. On 58 the iterator stores a string and pattern, with no materialized indices. On 61 an unsupported claim about recursion lost credit. The previous retrofit caller question (34) has a test-only caller. Reporting insufficient evidence does not establish absence of production callers. A stricter 120-word cutoff removes one raw pass in each arm on Ollama previous tasks and one in each arm on llama.cpp new tasks. No passing report exceeded the limit.

Replayed all 256 traces with the release MCP server and recorded model messages. Verified 800 citation rows against checkout source and 120 call rows against indexed edges. The 76 candidate source views included 81 functions and 483 numbered source lines. Six first lines began within a source line. The citation reviewer recorded no edits. All 60 Python tests and scripts/check_mcp.py passed. No new Desktop run or full Rust suite.

## What changed

The evaluation client now accepts `--isolate-batch` with `--source-view`. Some backends emitted several calls even with parallel calls disabled. The existing source view already ended discovery after matching complete bodies. The client still dispatched the rest of that assistant message. It could expose unrelated code, a competing implementation or an error after the selected source.

With isolation, each remaining core call receives a local `{"status":"not_executed"}` reply under its own ID. These requests never reach MCP, consume no RPC budget and add no ledger entries. The original assistant message is retained, including the proposed arguments. This does not remove prior messages or guarantee that all evidence is relevant. Earlier requests still run normally. Incomplete, stale, ambiguous and graph results cannot trigger the change. There is no backend, repository, language, identifier or answer switch. This can also discard useful supporting context.

The server, grants, prompts, schemas, report renderer and citation review are unchanged. The initial tools are code.search, code.context, code.read and tool.search. Explicit delegated grants are code.def, code.explain, code.impact and code.neighbors. The eight-RPC cap includes the existing optional host search. No cancellation is counted as a permission denial.

## Reproduction

Use the [pre-registered plan](batch-plan.md) and merged ae5be83. Run the release binary over stdio with a new process per question. Both arms used the same database per checkout. The previous 56 indexes were retained, and four new checkouts were freshly indexed. The 8B weights were identical (Llama 3.1 Q4_K_M, blob prefix 667b0c1932bc). The loopback endpoints were llama.cpp b12973 and Ollama. Native calls, temperature zero, 512 output tokens, the original user preamble and no system message. No grading retries. Timings include concurrent workloads and are descriptive only.

Run the following with OUT set to a fresh directory, PORT to one endpoint and BACKEND to its label. Repeat for each backend. The local harness additionally saved final model requests for replay and reused the prebuilt indexes.

```sh
for arm in base trial; do
  flag=""
  if [ "$arm" = trial ]; then flag=--isolate-batch; fi
  for suite in "" --fresh --transfer --audit --report-tasks --holdout --sites --behavior --batch; do
    python3 -B eval/toolsearch/code_probe.py "$BIN" "$SRC" --port "$PORT" \
      --staged --compact-results graph --grounded --citations --verify-citations \
      --render-evidence --focus-evidence --source-view $flag $suite
  done | python3 -c 'import sys,json
for i,s in enumerate(sys.stdin,1): print(json.dumps(dict(json.loads(s),task=i)))' > "$OUT/$BACKEND-$arm.jsonl"
done
python3 -B eval/toolsearch/blind_review.py "$OUT/review" "$OUT"/*.jsonl
```

Review raw.jsonl and report.jsonl separately against source. Each file has shuffled IDs, a task number and one output. Keep private.jsonl closed until grades are fixed. Record one object per line with the matching id and boolean pass field in raw-grades.jsonl and report-grades.jsonl. Run `python3 -B eval/toolsearch/blind_review.py "$OUT/review"` to join the grades. The input task numbers must denote the same questions in all files. Only the new questions were withheld from development. One reviewer performed both passes and can recognize repeated wording.

## New tasks

The [eight prompts](code-batch.tsv) and source keys were drawn before implementation and opened after 9ecf084. Both hashes matched. Recreate with `python3 eval/toolsearch/draw_behavior.py "$DB" "$SRC" "$DRAW" 8276401 C42 C44 C50 C21` using existing directories.

| IDs | Checkout | Decisive observations |
|---|---|---|
| 57–58 | rayon-rs/rayon 2de810e | Benchmark recursive inclusive product against factorial, splitting until equal endpoints. Construct MatchIndices with parallel string and pattern. |
| 59–60 | sphinx-doc/sphinx 3636776 | Check that the bound receiver is non-null with a default. Wrap and chain only if chaining is enabled. |
| 61–62 | vuejs/core 75e02b5 | Skip existing scope entries, mark the known name and insert it in a lazily created set. Set the skip flag and return the value. |
| 63–64 | fasterxml/jackson-databind 9684204 | Look up integer-to-float coercion and delegate failure, otherwise return the action. Advance the parent index and create an array child with index minus one. |

The sampler selected a benchmark and a bundled helper. Both remain in the denominator. This is a small test of named, short functions with explicit paths.

The [selective evidence experiment](select.md) retains direct call evidence while filtering later search hits.
