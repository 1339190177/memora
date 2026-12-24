# Completing masked statements with usage examples

The benchmark draws 32 official RepoEval API completion items from eight pinned Python snapshots. It keeps one item per source file and selects four items per repository by SHA-256 order. Each item matches a complete Python statement containing a call, occurs once as a statement in the original snapshot, and can be replaced by `pass` while preserving syntax and line numbers. The four items from the previous pilot are excluded. Four repositories were absent from that pilot. [Frozen cases](completion-usage-cases.jsonl)

All four holes in each repository are removed before indexing. The working copies contain one commit, and the capture checks the bytes of every unmasked tracked file against the original. The retrieval query and generation prompt use only the path and neighboring code. The FIM prompt shares the same surrounding source in every arm, with up to 4,096 bytes of verified repository excerpts.

- Memora ranks the lines of its 16 KB task page in the existing order.
- Memora with usage examples parses statements in files returned by that same task page. It ranks each complete statement containing a call by IDF-weighted identifier cosine similarity to nearby visible statements. It packs complete statements, deduplicates source coordinates, and refills from the original ranking.
- Auggie uses its full retrieved stream before the shared 4 KB cap.
- The usage control uses the withheld statement's call names to find examples anywhere in the repository and ranks them with the same similarity score.
- The definition control uses the withheld statement's call names to look up unique declarations. It generates only for cases where at least one whole declaration fits.

The usage metric counts complete statements with the same terminal callee name as a call in the withheld statement. It measures name matches and can include distinct bindings with the same name. The generation score compares Python ASTs. The first-statement metric reads the earliest complete statement from the model output, including multiline calls, to measure the expected fill when the model continues into the file. Full-output exact match is also recorded. The first-statement metric was added after observing continuations in the first batch and applied consistently across all arms.

## Results

| Evidence | Complete same-name usage | First statement exact | First statement exact on held-out repositories | Full output exact |
| --- | ---: | ---: | ---: | ---: |
| None | 0/32 | 7/32 | 6/16 | 1/32 |
| Memora | 13/32 | 10/32 | 7/16 | 2/32 |
| Memora with usage examples | 20/32 | 8/32 | 4/16 | 1/32 |
| Auggie | 14/32 | 10/32 | 7/16 | 1/32 |
| Usage control | 27/32 | 9/32 | 6/16 | 1/32 |

The Memora variant gained two exact completions and lost four relative to the original. Three of the four losses came from repositories absent from the pilot. The variant displaced at least one line from the original evidence on 31 of 32 cases. Auggie gained three exact completions and lost three relative to Memora. The first statement used exactly the target set of terminal call names on 26/32 cases with Auggie, 18/32 with Memora, and 17/32 with Memora plus usage examples.

The definition control applied to ten items. On that subset the first statement matched exactly in three cases with the complete definition, three with Memora, and one each with Auggie, no context, and either usage arm. The unique-name rule can still point to a different binding. These results support measuring which existing evidence a candidate displaces before changing its priority. The reranking policy remains an offline benchmark experiment.

[Per-case generation and usage coverage](completion-usage.tsv) · [Definition control](completion-definition.tsv)

## Reproduce

Use the pinned RepoEval archives and Python snapshots from the [dependency evaluation](README.md). The capture used Memora source revision `df8f65b`, which has the same Rust sources as the benchmark base `998d7da`, and Auggie 1.3.1. It used llama.cpp build 12977 and Qwen2.5-Coder-7B-Instruct Q4_K_M, release revision `13fb94bfda8c8cf22497dc57b78f391a9acb426a`. The two model files have SHA-256 hashes `89f120544682078148c5a86117de9af3a65c339111262f2d3ff01d80d48b14be` and `0183b3c850cfa96c31082c3af0123115300d3f62798c4448fa8f57bd0eac05e0`. Capture files and generated source stay local.

```sh
python3 completion_usage.py freeze --snapshots /path/to/repoeval-snapshots --dataset /path/to/datasets.zip --pilot cases.jsonl > /tmp/usage-cases.jsonl
cmp completion-usage-cases.jsonl /tmp/usage-cases.jsonl
python3 completion_usage.py capture --snapshots /path/to/repoeval-snapshots --cases completion-usage-cases.jsonl --work /tmp/usage-benchmark --binary /path/to/memora > /tmp/usage-captures.jsonl
python3 completion_usage.py definition-control --captures /tmp/usage-captures.jsonl --snapshots /tmp/usage-benchmark/snapshots > /tmp/definition-captures.jsonl
```

Start the local inference server with a 4,096-token context.

```sh
llama-server --host 127.0.0.1 --port 19643 --model /path/to/qwen2.5-coder-7b-instruct-q4_k_m-00001-of-00002.gguf --ctx-size 4096 --threads 3 --parallel 1
```

```sh
python3 completion_usage.py generate --fim --captures /tmp/usage-captures.jsonl --url http://127.0.0.1:19643 > /tmp/usage-fim.jsonl
python3 completion_usage.py generate --fim --captures /tmp/definition-captures.jsonl --url http://127.0.0.1:19643 > /tmp/definition-fim.jsonl
python3 completion_usage.py score --captures /tmp/usage-captures.jsonl --outputs /tmp/usage-fim.jsonl > completion-usage.tsv
python3 completion_usage.py score --captures /tmp/definition-captures.jsonl --outputs /tmp/definition-fim.jsonl > completion-definition.tsv
```
