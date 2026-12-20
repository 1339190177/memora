# Tool selection and evidence, round two

The [per-turn results](grok-workflows.tsv) preserve the first attempt, six targeted retries and the full workflow rerun. All tasks use public snapshots or synthetic records. No private database is required.

## Code questions

Use the [previous Grok setup](code-retrieval.md#grok-efficiency-after-117) with Cursor Agent CLI 2026.12.15-99da7c2 and `grok-4.7-high`. Tasks 1–16 are unchanged. Tasks 17–22 use [transfer](code-transfer.tsv) and 23–28 use [audit](code-audit.tsv). The baseline includes the first efficiency changes through cc69160. The first candidate adds graph direction validation, test-source excerpts, Java declaration hints, short function completion and cross-tool deduplication. Both predate the merge of #120 and #121.

| Run | Required facts and exact citations | Calls | Result bytes | Median CLI seconds |
|---|---:|---:|---:|---:|
| Baseline 1–16 | 14/16 | 50 | 315,710 | 33.135 |
| First 1–16 | 15/16 | 50 | 303,550 | 31.415 |
| First 17–28 | 12/12 | 24 | 175,908 | 29.080 |

Manual grading requires requested behavior, paths and exact lines, including range endpoints. We ignore verbosity. For task 12 we additionally require the requested test assertion. The baseline cited the regex but lacked the Axios test. It also cited the annotation range on task 14. The candidate cited the test at lines 15–16 and GsonBuilder.serializeNulls at 237. On task 16 it gave the exact condition but cited only 350–352, missing the individual line 351. These stricter checks and fresh model turns make this table separate from the earlier 80 to 56 call comparison. Calls stayed flat here. Task 8 fell from six to two calls while task 11 rose from one to six.

## Synthetic workflows

[Questions 29–60](workflow-questions.tsv) exercise memory, domain knowledge, checkpoints, session handoffs and work items. Each uses a fresh workspace, connection and copy of the same fixture. Start Memora with `mcp --agent codex --tool-task "$query" --tool-feedback --tool-window 8`. Allow the read tools in the fixture, memory.explain and tool.search. Deny delegated execution, shell, files, web and other servers. Prepend the following to the query for the model.

> Use only the read-only Memora MCP tools. No shell, files, web or agents. Use up to 5 calls. Answer briefly, keeping original values and identifiers.

| Run | Target initially visible | Target invoked | Required facts | Calls | Result bytes | Median CLI seconds |
|---|---:|---:|---:|---:|---:|---:|
| First | 26/32 | 26/32 | 28/32 | 71 | 49,530 | 25.665 |
| Six selected retries | 6/6 | 6/6 | 6/6 | 15 | 8,917 | 25.380 |
| Full rerun | 32/32 | 32/32 | 32/32 | 48 | 33,103 | 27.275 |

The first agent often had no way to invoke newly discovered tools. Tasks 42 and 43 recovered the facts through other reads. Tasks 41, 50, 53 and 59 missed the facts. On 41 the test proxy stopped on a disallowed delegation attempt. The harness allowed eight calls despite the five-call prompt. First attempts 50, 53 and 59 exceeded five. The full rerun used at most three.

The retry build added compound preloading and improved knowledge matching. The full rerun also restricted inference to recognized first reads, respected exclusions and incorporated main through 2e2f41a. The first proxy filtered the recorded catalog and normalized project paths in logs but forwarded the original server replies. The rerun forwarded the filtered and normalized replies too. CLI tool permissions applied throughout. Treat the comparison as end-to-end diagnostics with a changed harness. Overlapping CLI processes, startup and service variance affect wall time. Lower call counts did not yield lower median workflow time.

Calls count recorded MCP content responses including errors, excluding schema requests and attempts blocked before a response. Bytes count the first text item in each logged response in UTF-8. A delegated call is listed under the target. The answer column grades the requested facts independently of tool use. Dashes indicate code questions without a designated tool.

## Repeatable checks without a model

```sh
cargo build --locked
python3 eval/toolsearch/workflows.py target/debug/memora
python3 eval/toolsearch/bench.py target/debug/memora cases.tsv holdout.tsv challenge.tsv unseen.tsv paraphrase.tsv reworded.tsv unfamiliar.tsv
```

The [fixture](workflows.py) initializes a temporary Git project and database, approves three example decisions and seeds the other records. Each new connection checks initial visibility before executing a fixed read path. The fixture key supplies scripted arguments and the anchor checks result content. Neither field is provided to Grok.

The seven discovery suites cover 63 targets. Hit@1 moved from 229/237 to 237/237. Hit@3 stayed at 237/237 and unrelated matches stayed at 0/64. Eight ordering failures and six workflow misses informed tuning. These results measure regression coverage on known prompts. No embedding server was used.

## Qualified method lookups after #124

[Per-turn measurements](grok-qualified.tsv) use the same CLI, source revisions and eight-call cap. The 16 selected source tasks are 1, 3–6, 11–16, 19, 21, 22, 27 and 28 from the numbering above. The sample includes known failures and excludes graph-only tasks. Each turn used its own copy of a fresh index built on 4a7b43e. Baseline turns ran first, then candidate turns, with up to four concurrent CLI processes.

| Build | Strict answers | MCP calls | Result bytes | Median CLI seconds |
|---|---:|---:|---:|---:|
| 4a7b43e | 13/16 | 35 | 373,940 | 28.410 |
| Candidate | 15/16 | 26 | 212,288 | 27.655 |

Manual grading uses the requested behavior and exact source anchors. As above, a cited range only credits its endpoints. The baseline omitted the exact factory addition at 753 on task 4, cited 15–17 without naming the assertion at 16 on task 12 and missed condition line 351 on task 16. The candidate missed only 351. Task 6 dropped from six calls to one and task 27 from three to one. Tasks 12 and 13 increased from two calls each to three and five respectively. A fixed replay of the initial searches for Transaction.apply and Transaction.selection Helix core returned the requested method first in both cases. The baseline ranked unrelated functions first.

A separate retry after clarifying the statement citation hint covered tasks 6, 12, 13 and 16. All four met the grading anchors including 351. Task 13 still spent six calls looking up the field declaration as well as its assignment. Keep these retries separate from the paired scores. The 16 known tasks give limited evidence about other repositories, and CLI timing includes startup and model variance.

## Compound reads with Codex CLI

The [12 bilingual probes](workflow-intents.tsv) cover three session transfer reads, six checkpoint lookups and three knowledge lookups. On each fresh connection, check the initial tool list with the task hint before running discovery on the same query. The Rust regression checks the prerequisite too, with code tools both enabled and disabled.

| Measurement | 3e3740f | Candidate on 04c90b3 |
|---|---:|---:|
| Target in initial list | 9/12 | 12/12 |
| Target first in discovery | 7/12 | 12/12 |
| Target anywhere in first three | 7/12 | 12/12 |
| Scripted workflow paths on candidate | — | 32/32 |

The baseline returned only checkpoint.record for probe 3, a request to open a session transfer by number. No write ran. The original seven discovery suites stayed at 237/237 first with 0/64 unrelated matches. Including conversation, generalization, transfer and fresh gives 358/363 first, 363/363 in the first three and 3/98 unrelated matches on both builds. The false positives concern approval of a memory or checkpoint and an ambiguous version check. The probes informed development and measure regression coverage.

Use the synthetic workflow setup and prompt above with Codex CLI 0.177.4, gpt-6.3-astra, medium, ephemeral read-only sessions and no tool pins or embeddings. Require both src/parcel.rs and demo-session in the final answer. Verify the initial catalog and all completed MCP calls against the server trace. The four paired rows use one-based probe numbers, excluding the header.

| Probe | Baseline facts | Candidate facts | Calls before → after | Result bytes before → after |
|---|---|---|---:|---:|
| 4 | Both | Both | 2 → 2 | 1,062 → 1,062 |
| 7 | Neither | Both | 5 → 2 | 1,949 → 1,062 |
| 8 | Neither | Both | 5 → 2 | 1,948 → 1,062 |
| 9 | Both | Both | 2 → 2 | 1,062 → 1,062 |
| Total | 2/4 | 4/4 | 14 → 8 | 6,021 → 4,248 |

On 7 and 8 the baseline tried discovery three times, then memory.search and memory.recall. The candidate always called checkpoint.list followed by checkpoint.show. Two additional candidate prompts also returned both facts with two calls each.

- Read the list of checkpoints, then open the most recent one. Give the modified path and originating chat ID.
- 先列出检查点，再打开第一条，告诉我它改了哪个文件，以及对应的会话编号。

The table uses the final MCP implementation. An earlier candidate also passed all six CLI turns but missed a separate scripted session handoff. The final scripted rerun passed after restoring that reference. Median wall time on the four paired prompts was 74.78 s and 60.03 s. Concurrency differed (two vs three), and the sample includes startup and model latency. Only the paired call and byte counts support a direct efficiency comparison here.

```sh
cargo test --locked --lib workflow_paraphrases_agree_on_the_final_read
python3 eval/toolsearch/bench.py target/debug/memora workflow-intents.tsv
python3 eval/toolsearch/bench.py target/debug/memora cases.tsv holdout.tsv challenge.tsv unseen.tsv paraphrase.tsv reworded.tsv unfamiliar.tsv conversation.tsv generalization.tsv transfer.tsv fresh.tsv
```
