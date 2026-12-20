# Read efficiency with Qoder CLI

[100 bilingual tasks](efficiency.tsv) and the initial scoring rule were committed in d12e06b before implementation. [Per-turn data](efficiency-runs.tsv) includes all four runs, including failures. Row numbers start at one after the header.

## Results

| Build | Evidence-backed answers | MCP calls | Text bytes | Redundant searches | CLI tool errors | Median seconds | Credits | Credits per success |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| eba621c default | 88 | 317 | 209,343 | 21 | 7 | 11.135 | 6.438 | 0.0732 |
| 6069a40 guided | 89 | 310 | 140,756 | 3 | 0 | 10.480 | 4.921 | 0.0553 |
| b8e6ffa guided | 91 | 273 | 132,027 | 0 | 0 | 11.040 | 3.990 | 0.0438 |
| 4dd325f guided | 98 | 235 | 137,170 | 1 | 1 | 10.615 | 4.109 | 0.0419 |

| Task group | Baseline | First guided | Summary fix | Keyword guidance |
|---|---:|---:|---:|---:|
| Checkpoint | 15/16 | 16/16 | 16/16 | 16/16 |
| Work item | 16/16 | 15/16 | 16/16 | 16/16 |
| Session transfer | 16/16 | 11/16 | 16/16 | 16/16 |
| Project memory | 16/16 | 16/16 | 16/16 | 16/16 |
| Domain knowledge | 10/16 | 13/16 | 9/16 | 15/16 |
| Two sources | 15/20 | 18/20 | 18/20 | 19/20 |

Twelve tasks improved and two regressed from baseline to final. The first guided build sometimes classified requests for summaries or pending work as creation requests. The second recovered those reads but often exhausted the prompt budget on individual keywords. The third explained that domain search accepts several terms with OR semantics and made source vocabulary available when space allowed. It used slightly more credits and returned more bytes than the second.

- On row 40 the answer explicitly declined to confirm a guessed routing alias. The literal alias occurred in the answer but was missing in the evidence. The combined check rejected it.
- On row 85 the model could discover memory.explain but could not use it in the initial list. It passed a memory alias to knowledge.inspect. That tool rejected the ID on the fifth call.

## Method and limits

Qoder CLI 1.1.81 selected DeepSeek-Flash in every init event. The task runner starts up to five processes, each with a fresh database copy, empty directory, strict MCP config, no built-in tools and a read-only proxy. Each build seeds a new instance of the [same synthetic project](workflows.py). The prompt asks for up to five calls. The proxy caps requests at eight. Three baseline turns exceeded five, compared with zero on the last run. CLI credits include failed tasks. The CLI reports a generic backend label. Cache state, service variance and concurrency influence timing and charges.

Each of five domains contributes 16 combinations of two or three fields. Twenty ordered pairs combine domains. Local oMLX Qwen4-35B-A3B-oQ4e-mtp generated candidate wording without values. Forty prompts kept generated wording after field checks. The remaining prompts use field templates. The same small fixture underlies earlier workflow tests. The first guided run exposed failures used in later iterations. This is a regression suite with correlated tasks. It cannot estimate performance on independent projects.

The scorer checks all required strings in both the final answer and successful non-discovery text payloads. It ignores case and spacing within multiword values. It cannot prove a statement is affirmative or that each field came from its intended source. Counting all response text blocks includes recovery hints in byte costs while only the first JSON payload supplies evidence. The script flags repeated name and argument pairs, empty discovery, discovery limited to visible tools, unmatched observed IDs, protocol errors and client-side invocation failures. Unmatched IDs are diagnostic. Portable IDs and idempotency keys count as valid session identifiers. The same scoring script was run on all saved traces.

## Controls

- The host selects standard, lean or guided. The latter two trim selected descriptions, remove unsigned format annotations while retaining numeric constraints, omit null object fields in selected reads, and plan up to three schemas when given a task. Guided adds search and recovery instructions. The service cannot infer the client model. Only guided was compared with the baseline using Flash.
- Output key contracts are curated because the handlers return JSON text. The router matches eligible single required inputs by scope, field and primitive type. The planner uses explicit scope and action vocabulary, supports three named reads and a knowledge-to-memory authorship path, and never invokes a tool. A budget can omit a later step.
- Optional tool history stores counts of consecutive successful suggested reads in a separate SQLite file, capped at 255 per pair. The caller chooses the isolation boundary with the file path. The signal only breaks ties among already suggested reads. History was disabled for the paired runs. Real stdio tests cover reuse across connections, invalid-ID recovery and the three-read path. No task text or arguments are stored in the history table.

## Reproduction

The first block runs offline with no model charges. CI exercises the profile checks and scorer tests.

```sh
cargo build --locked
python3 -B eval/toolsearch/profiles.py target/debug/memora
python3 -B -m unittest discover -s eval/toolsearch -p test_efficiency.py
```

The next block sends 100 synthetic requests per build to the authenticated Qoder CLI account and consumes credits. Use fresh output directories outside the repository. The directories contain local traces and should stay private.

```sh
python3 -B eval/toolsearch/efficiency.py --binary "$BASE" --jobs 5 "$OUT/base"
python3 -B eval/toolsearch/efficiency.py --binary "$BIN" --jobs 5 "$OUT/guided" -- --tool-profile guided
python3 -B eval/toolsearch/efficiency.py "$OUT/base" > "$OUT/base.tsv"
python3 -B eval/toolsearch/efficiency.py "$OUT/guided" > "$OUT/guided.tsv"
```
