# Read prerequisites and tool-set coverage

## What the scores measure

Baseline 10d5ead includes #136. For each task, start a fresh default MCP connection with the original task hint. Check tools/list before tool.search, excluding the four permanent entries. Then check the first three schemas returned by tool.search. Each positive requires its entire annotated set in either measurement. For negatives, success requires an empty result. Count rows with any non-read candidate across both surfaces separately. Discovery never executes these candidates.

[Original](completeness.tsv) includes eight development prompts and 18 reserved prompts frozen before implementation. [Rewrites](completeness-blind.tsv) and [mixed-language requests](completeness-mixed.tsv) were generated in successive rounds by local oMLX Qwen4-35B-A3B-oQ4e-mtp at temperature 0.6, using the original questions without the answer keys. Labels were inherited. Some prompts repeat or change phrasing across languages. Each round informed later fixes. The three rounds are related, and the final runs measure regression coverage.

Initial visibility and first-page completeness had identical counts. Each cell shows baseline → first candidate for that set → final replay.

| Suite | Two required / 13 | One required / 5 | Correct empty / 8 | Non-read candidates / 26 |
|---|---|---|---|---|
| Original | 1 → 11 → 13 | 5 → 5 → 5 | 7 → 8 → 8 | 5 → 0 → 0 |
| Rewrites | 4 → 12 → 13 | 4 → 4 → 5 | 5 → 5 → 8 | 6 → 2 → 0 |
| Mixed | 1 → 11 → 13 | 3 → 4 → 5 | 6 → 8 → 8 | 8 → 1 → 0 |

The first candidate missed two checkpoint field requests in the reserved prompts. Rewrites exposed ambiguous pull requests, removal verbs and session reads. The mixed run exposed a conflict between listing files and listing checkpoints, plus a fetch request that suggested writes. The final Rust test also exercises each suite with the code catalog enabled.

## Codex CLI

Use the [synthetic project and read-only prompt](workflows.md#synthetic-workflows) with Codex CLI 0.177.4, gpt-6.3-astra, medium, no pins, no embeddings, no delegated calls and three concurrent processes. Each turn gets a fresh copy of the same database. Count completed tool responses and the UTF-8 bytes of their first text item. Verify the answer separately from the tool path. Rows use one-based original data row numbers.

| Row | Required facts | Baseline → candidate | Calls | Result bytes | Candidate calls in order |
|---|---|---|---|---|---|
| 1 | src/parcel.rs and demo-session | Timeout → pass | 4 → 2 | 975 → 1,062 | checkpoint.list, checkpoint.show |
| 3 | src/parcel.rs and demo-session | Fail → pass | 4 → 2 | 3,701 → 1,062 | checkpoint.list, checkpoint.show |
| 4 | src/parcel.rs | Fail → pass | 4 → 2 | 2,850 → 1,062 | checkpoint.list, checkpoint.show |
| 5 | memory:3 | Pass → pass | 1 → 3 | 1,958 → 1,392 | knowledge.query, knowledge.inspect, memory.search |
| 13 | 5 mm | Fail → pass | 5 → 2 | 6,216 → 3,204 | handoff.list, handoff.get |
| 15 | src/parcel.rs | Pass → pass | 1 → 1 | 831 → 831 | session_handoff.list |
| Total | | 2/6 → 6/6 | 19 → 12 | 16,531 → 8,613 | |

The 150 s timeout counts as a failure. A separate retry finished in 103.08 s and still missed both facts. The candidate ran twice, including e11324e after rebasing onto #138. Both runs gave the same facts and call counts. The last mixed-language fixes were checked via stdio and Rust. Small sample, synthetic data and model latency limit generalization. Row 5 took two more calls. Row 15 needed only the list to answer, so the annotated pair is a conservative discovery target.

## Qoder CLI with DeepSeek

Run the same six tasks, fixture, prompt and read-only proxy with Qoder CLI 1.1.81. Select the model per process with `--model DeepSeek-Flash` or `--model DeepSeek-V4-Pro`. Use `--tools ""`, `--strict-mcp-config`, the isolated Memora server, `--no-session-persistence` and `--output-format stream-json` in print mode. Verify the model and initial tools in the init event, count completed calls at the server and check the final answer for the facts above. Sum the CLI's `total_credits` over the six turns. Credits and latency vary between runs. The usage event used a generic model label and reported zero tokens, so we cannot verify the backend model or infer token costs.

| Model | Build | Answers | Calls | Result bytes | Median seconds | Credits |
|---|---|---:|---:|---:|---:|---:|
| Flash | 10d5ead | 3/6 | 23 | 20,480 | 13.02 | 0.585 |
| Flash | eb000a4 | 5/6 | 15 | 9,329 | 11.39 | 0.311 |
| Flash | Revised handoff descriptions | 6/6 | 11 | 8,405 | 8.20 | 0.204 |
| V4 Pro | 10d5ead | 3/6 | 21 | 13,146 | 19.41 | 2.267 |
| V4 Pro | eb000a4 | 6/6 | 13 | 8,878 | 11.01 | 1.140 |

Both baselines missed rows 3, 4 and 13. Pro also attempted an unavailable tool on row 4 and exceeded the five-call prompt on row 3. A separate Pro replay on eb000a4 passed 6/6 in 14 calls for 0.942 credits. Qoder warned about an unrecognized `uint` schema format. No Flash tool call returned an error.

On eb000a4 Flash saw both handoff tools on row 13 but spent its five calls searching and listing. The list now identifies the field to pass as handoff_id, and the detail description names the goal and acceptance criteria. Flash then used handoff.list followed by handoff.get for the original and both rewrites, recovering the 5 mm requirement. The two additional rewrites are excluded from the table. This is a tuned replay. Row 5 also dropped from three calls to two without a knowledge tool change, so some differences reflect model variability.

## Fusion, feedback and budgets

On the existing 461 queries, baseline Hit@1 was 358/363. The candidate reached 359/363. Hit@3 stayed 363/363 with three false positives among 98 negatives. They concern approval and ambiguous version checks. On e11324e, lexical, weighted hybrid and reciprocal rank fusion tied. Both hybrid runs triggered embedding activity on 28/461 queries after catalog warmup using Qwen3-Embedding-0.6B-Q8_0 on loopback. RRF stays opt-in. Feedback learns only consecutive successful suggested reads inside one connection and only reranks an existing single-page read shortlist.

For the checkpoint file question, the full task schemas cost 344 and 353 serialized bytes. Budgets of 0, 100 and 250 estimated tokens preloaded zero, one and both schemas respectively. A low cap can omit a prerequisite. Each schema costs its compact JSON byte length divided by four, rounded up. Actual model token counts vary. Permanent tools and runtime discovery pages are unaffected.

## Reproduce

Run from the repository root. Set BIN to the built Memora executable. The last two commands require a dedicated local embedding server and its log.

```sh
cargo build --locked
BIN=target/debug/memora
cargo test --locked --lib
python3 scripts/check_mcp.py "$BIN"
python3 -B eval/toolsearch/workflows.py "$BIN"
for suite in completeness completeness-blind completeness-mixed; do
  python3 -B eval/toolsearch/completeness.py --suite "eval/toolsearch/$suite.tsv" "$BIN"
done
python3 -B eval/toolsearch/hybrid.py "$BIN" "$PORT" --log "$LOG"
python3 -B eval/toolsearch/hybrid.py "$BIN" "$PORT" --log "$LOG" --rrf
```
