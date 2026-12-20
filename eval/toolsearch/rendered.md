# Client-generated source references and call chains

The optional report separates the model's explanation from source locations and graph facts. **30 of 64 reports met the content rubric, compared with 7 of 64 verified prose answers.** Both views use the same generations. This measures the usefulness of a combined client response. It cannot establish a change in model reasoning or tool choice.

| Llama 3.1 8B Q4_K_M backend | Tasks | #118 review.text | Client report | Also within 120 words, before → after | MCP calls |
|---|---|---|---|---|---|
| llama.cpp | Previous 26 | 6 | 9 | 5 → 9 | 88 |
| Ollama | Previous 26 | 1 | 14 | 1 → 14 | 138 |
| llama.cpp | Additional 6 | 0 | 3 | 0 → 3 | 23 |
| Ollama | Additional 6 | 0 | 4 | 0 → 4 | 33 |

[Per-turn results](rendered-8b.tsv) include counts, timings, paired content grades and length checks. No baseline pass was lost. Three llama.cpp generation errors count as failures. Ollama dispatched no nested graph calls. Its gains came from evidence already in regular tool results and host supplements. There was one exact repeat among 282 requests. On Ollama 30 an invalid read was retried after a context lookup cleared the read ledger. Neither read succeeded. Rendering made zero requests.

## How the client works

- Keep the unmodified user prompt, including the original request for locations. No new system message, hints or model pass. The model may still generate citations. Only the client constructs the final references. Model-provided file names, numbers and arrows never populate table fields.
- Use successful results from the current stdio connection. Select observed definitions by identifiers or file stems in the question. Reject ambiguous locations and avoid substituting a different named class for a requested method. Simple English intent and directory heuristics can miss relevant code. No benchmark IDs, reference answers, external lookups or repository reads enter the renderer.
- Show the indexed starting line, which may be an annotation, plus up to eight subsequent source statements for one symbol or four per symbol for multiple definitions. Preserve original coordinates, skip conflicting bodies and require a matching context handle and range for page attribution. A source row is an excerpt, not a verified interpretation of the statement.
- For resolved explain and impact results, follow typed predecessor IDs within each direction and require adjacent depths. Chains run from caller to callee. The site belongs to the indicated caller. A direct search neighbor can supply one hop. Never join unrelated search hits into a longer path. Retain resolution and confidence. These are indexed relationships, with no guarantee of runtime reachability or complete coverage.
- For graph-only questions discard the model's narration. For behavior questions keep up to 64 words of complete prose sentences, prioritizing conditional and return statements. Drop code blocks, tool syntax and recognizable location claims. This heuristic can omit useful explanations or leave incorrect prose. Retain raw answer, #118 review and report separately. A failed generation has no report.

## Comparison protocol

Merged #118 at 0926fd6 including #116. Rebuilt isolated indexes on the [same three snapshots and model settings](citations.md#paired-procedure). One fresh real stdio connection per turn, two local model endpoints, 32 questions each. The previous [eight](code-questions.tsv), [six](code-fresh.tsv), [six](code-transfer.tsv) and [six](code-audit.tsv) are unchanged. [Six additional prompts](code-render.tsv) were fixed before generation. The renderer was developed during the run. Treat results as exploratory, without an independent holdout.

For each recorded turn replayed the assistant messages with the new probe through a fresh real MCP connection. All 64 reproduced the model-visible messages, final request payload, call records, repeat blocks, answer or failure, and #118 review. This replay tests the client on identical evidence and does not resample the model. For evaluation only, checked all 147 source rows against the pinned files for existing coordinates and matching source text where included. Checked 34 call rows for callee names on the indicated lines and destination file existence. These checks do not validate the prose. No full Rust or Codex Desktop rerun for this eval-only change.

Manually scored the complete client report against [the previous rubric](verified.md) and the new anchors below. Require correct behavior in model prose where requested, plus required paths, symbols, lines and exact expressions or graph fields in the combined answer. A source table alone cannot pass a behavior question. Graph-only tasks may pass without prose. Count visible words in both versions by splitting on whitespace and cell boundaries and ignoring punctuation-only tokens. Table headers and source code count. Timings are the original generation runs with overlapping local processes, with no claim of a latency improvement.

- Prior task 7 on llama.cpp and new task 27 gained correct depth and call direction. Ollama 27 only had one hop and remains incomplete.
- For Ollama 20 and 25 the prose identifies the iterator or option returned. The exact Rust expressions come from the rows. Ollama 24 still names the wrong flag, so the correct assignment in the table earns no pass.
- On llama.cpp 14 the model misinterprets the exact emptiness condition. On task 10 it reproduces a malformed regex. Both fail despite correct source evidence. Tasks with missing explanation, including llama.cpp 20, also fail.

| New task | Required evidence |
|---|---|
| 27 | Axios isAbsoluteURL, buildFullPath at lib/core/buildFullPath.js:17 then callers httpAdapter::dispatchHttpRequest at lib/adapters/http.js:222, dispatchXhrRequest at lib/adapters/xhr.js:85 and Axios::getUri at lib/core/Axios.js:187, all explicit_import |
| 28 | toFormData called by transformRequest at lib/defaults/index.js:83, AxiosURLSearchParams at lib/helpers/AxiosURLSearchParams.js:39 and toURLEncodedForm at lib/helpers/toURLEncodedForm.js:8, all explicit_import |
| 29 | GsonBuilder.setFormattingStyle at gson/src/main/java/com/google/gson/GsonBuilder.java:528, requireNonNull rejects null at 529, returns this at 530 |
| 30 | Same file, generateNonExecutableJson at 208 sets the flag true at 209 and returns this at 210 |
| 31 | helix-core/src/transaction.rs ChangeSet::with_capacity at 61, Vec::with_capacity at 63, both lengths zero at 64 and 65 |
| 32 | Same file, Transaction::insert_at_eof at 657 inserts text at 658 and returns self at 659 |

## Reproduction

Run on each loopback endpoint. Keep raw output local because it may contain source code. The original four tools and explicit grants are unchanged. The eight-call limit includes the existing optional host search.

```sh
for suite in "" "--fresh" "--transfer" "--audit" "--report-tasks"; do
  python3 -B eval/toolsearch/code_probe.py target/debug/memora "$SOURCE" --port "$PORT" \
    --staged --compact-results graph --grounded --citations --verify-citations --render-evidence $suite
done
python3 -B -m unittest discover -s eval/toolsearch
```

## Sample reports

**Axios two-hop impact on llama.cpp**

### Source references
|symbol|site|evidence|
|---|---|---|
|isAbsoluteURL|lib/helpers/isAbsoluteURL.js:10|function isAbsoluteURL(url) {|

### Indexed calls
|depth|chain|caller|site|destination|resolution|confidence|
|---|---|---|---|---|---|---|
|1|buildFullPath → isAbsoluteURL|buildFullPath|lib/core/buildFullPath.js:17|lib/helpers/isAbsoluteURL.js|explicit\_import|1.0|
|2|httpAdapter::dispatchHttpRequest → buildFullPath → isAbsoluteURL|httpAdapter::dispatchHttpRequest|lib/adapters/http.js:222|lib/core/buildFullPath.js|explicit\_import|1.0|
|2|dispatchXhrRequest → buildFullPath → isAbsoluteURL|dispatchXhrRequest|lib/adapters/xhr.js:85|lib/core/buildFullPath.js|explicit\_import|1.0|
|2|Axios::getUri → buildFullPath → isAbsoluteURL|Axios::getUri|lib/core/Axios.js:187|lib/core/buildFullPath.js|explicit\_import|1.0|

**Helix insertion on Ollama**

### Model explanation
The \`Transaction.insert\_at\_eof\` function inserts the supplied text at the end of the transaction. It returns the transaction itself.

### Source references
|symbol|site|evidence|
|---|---|---|
|Transaction::insert\_at\_eof|helix-core/src/transaction.rs:657|pub fn insert\_at\_eof(mut self, text: Tendril) -&gt; Transaction {|
|Transaction::insert\_at\_eof|helix-core/src/transaction.rs:658|self.changes.insert(text);|
|Transaction::insert\_at\_eof|helix-core/src/transaction.rs:659|self|

See also the [failure analysis and independent holdout](focused.md) for the optional focused client.
