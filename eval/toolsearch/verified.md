# Citation checks on a single retrieval turn

## Trust boundary

The opt-in probe builds an in-memory evidence index from successful projections after the existing staged, compact and grounded processing. Only the results visible to the model on this connection are eligible. No model call, MCP request, repository read, new schema, cross-turn cache or grant is added. Failed calls and repeat notices are excluded. Repository strings are untrusted data. A matching citation says nothing about the safety or truth of the quoted code.

The original answer remains in `answer`. The additional `review` object contains:

- `text` and `changes` for proposed location edits. A candidate must be unique in this turn. For a source quotation the original site must itself display conflicting text. An exact named definition or an explicit caller/callee pair can also identify a replacement. Ambiguous, multi-site and multi-sentence lines are left alone. Fenced examples are never edited.
- `unresolved` for unsupported edges, inconsistent hop or resolution metadata, unseen coordinates and coordinates present without a verified claim. Absence of a flag does not mean an answer passed. The checker covers selected English and Markdown patterns including path:line, path#Lline, named definitions, arrows and quoted call relationships. Bare line numbers, paraphrases and control flow are not generally checked.
- `quotations`, `definitions` and `graph` for exact supporting references. Indexed edges have a caller-side location. A destination file paired with an outgoing call line is treated separately. The index can be incomplete, stale or heuristic. A missing edge is unsupported by this turn, not proven impossible. A location alone does not verify the associated claim.

## Reproduction

Use the [same pinned projects and runtime settings](citations.md#paired-procedure) for each local endpoint. Build the server with cargo build --locked. Run the following in a POSIX shell:

```sh
for suite in "" "--fresh" "--transfer" "--audit"; do
  python3 -B eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" \
    --port "$PORT" --staged --compact-results graph --grounded \
    --citations --verify-citations $suite
done
python3 -B -m unittest discover -s eval/toolsearch
```

Score the raw answer and review.text from the **same** generation. Keep evidence attachments separate. Raw responses and source text can be sensitive. The [score sheet](verified-8b.tsv) contains counts only. Seconds are original model-turn wall times. Errors have no answer or review. The unchecked column counts location-only flags, while unobserved counts missing coordinates. Neither count measures factual errors.

## 52 paired results

The server and probe baseline were the tree of bdfae49, the merge of #117 including #115. Rebuilt isolated indexes. Used real stdio servers on each turn and Llama 3.1 8B Q4_K_M via llama.cpp and Ollama. The four entry tools stayed code.search, code.context, code.read and tool.search. Only code.def, code.explain, code.neighbors and code.impact had delegate grants. No tool hints, extra messages or answer-key data went into model requests.

The [previous rubric](citations.md#manual-scoring) requires requested behavior, names, full paths and line numbers. The additional six [questions](code-audit.tsv) were fixed before generation. The checker evolved while results were available, including support for passive caller wording and direct search evidence. This is an exploratory comparison without a blind holdout.

| Runtime | Tasks | Content complete before → after | Also within 120 words | Requests | Errors |
|---|---|---|---|---|---|
| llama.cpp | Previous 20 | 4 → 4 | 3 → 3 | 68 | 1 |
| Ollama | Previous 20 | 0 → 1 | 0 → 1 | 107 | 0 |
| llama.cpp | Additional 6 | 2 → 2 | 2 → 2 | 20 | 1 |
| Ollama | Additional 6 | 0 → 0 | 0 → 0 | 31 | 0 |

All 226 tool calls came from the original turns, with no exact repeat sent. The checker used zero extra calls. We replayed the recorded assistant messages through the integrated probe with fresh MCP connections. All 52 traces reproduced the tool messages, final request payloads, call records, repeat blocks and answers or errors. This checks integration without regenerating answers. No Codex Desktop or full Rust suite rerun for the Python-only change.

### Observed changes and limits

- Ollama 19 cited the closing brace at 554 for a quoted self expression. The page showed self at 553. Fixing the line completed the answer.
- Ollama 9 cited 23 for the signal check at 22. Corrected, but missing call sites and an incorrect rejection guard still failed the task. An early matcher also moved a correct occurrence at 35 to 52 because only one copy of the statement was visible. Requiring a contradictory source line at the old site prevented that regression.
- Both final edits were manually checked against the pinned source. No harmful edit was observed. There were no automatic path changes in the live set. Wrong-path and reversed-edge cases also have synthetic tests. The rule cannot establish global uniqueness from bounded results.
- On llama.cpp 7 the graph attachment distinguishes one direct edge and three indirect edges. The depth claim is flagged, and the prose remains incomplete. On Ollama 22 a real AxiosHeaders location failed to establish a call to combineURLs. The checker flagged the pair without inventing an alternative.
- The checker missed the inference behind Ollama 10, which attributed a URL test to a comment. It cannot generally infer what prose refers to. It also cannot fill a missing path or reason about a wrong return condition from an unquoted statement.
- Attachments can be useful without changing the grade. Ollama 21 recovered all three recorded resolutions in the graph attachment. Ollama 26 returned the definition and both initialization lines as matched quotations. Neither was counted as a corrected answer.

### Additional grading anchors

| Task | Required evidence |
|---|---|
| 21 | Axios buildURL callers httpAdapter::dispatchHttpRequest at lib/adapters/http.js:385, dispatchXhrRequest at lib/adapters/xhr.js:87 and Axios::getUri at lib/core/Axios.js:188, all explicit_import |
| 22 | buildFullPath calls combineURLs at lib/core/buildFullPath.js:18, explicit_import, confidence 1.0 |
| 23 | gson/src/main/java/com/google/gson/GsonBuilder.java setLenient 548, setStrictness(Strictness.LENIENT) 549 |
| 24 | Same file, enableComplexMapKeySerialization 325, complexMapKeySerialization true 326, return this 327 |
| 25 | helix-core/src/transaction.rs Transaction::selection 520, self.selection.as_ref() 521 |
| 26 | Same file, Transaction::new 507, ChangeSet::new(doc.slice(..)) 509 and selection None 510 |
