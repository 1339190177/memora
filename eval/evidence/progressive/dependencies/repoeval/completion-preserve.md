# Completing statements in ranked evidence

This replay uses the same 32 masked Python statements, eight RepoEval snapshots, 4,096-byte evidence cap, and Qwen2.5-Coder-7B FIM setup as the [usage comparison](completion-usage.md). The Auggie 1.3.1 column uses its saved retrieval and generation from that comparison. The candidate selector sees the masked checkout and the original Memora excerpt. It uses the withheld statement only in scoring.

It finds Python statements containing calls with at least one nonblank line in the Memora excerpt and at least one missing nonblank line. It checks candidates in order of first occurrence in the excerpt. For each candidate, the captured lines must be contiguous in the excerpt and in source order. The replay fills in the missing lines at that position, keeping the original text and relative order of existing rows. It skips statements already visible in the prompt. The first variant uses the remaining bytes. The second may also release lower-ranked lines, starting at the tail. It preserves every originally complete call statement and declaration, each finished repair, and all evidence preceding or within the span being completed. It verifies source coordinates and measures the rendered excerpt against the cap.

| Evidence | Changed vs. Memora | Complete same-name usage | First statement exact | First statement exact on prior holdout | Full output exact |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 32/32 | 0/32 | 7/32 | 6/16 | 1/32 |
| Memora | 0/32 | 13/32 | 10/32 | 7/16 | 2/32 |
| Memora with usage examples | 31/32 | 20/32 | 8/32 | 4/16 | 1/32 |
| Auggie | 32/32 | 14/32 | 10/32 | 7/16 | 1/32 |
| Complete using remaining bytes | 2/32 | 13/32 | 10/32 | 7/16 | 2/32 |
| Complete with tail eviction | 15/32 | 13/32 | 10/32 | 7/16 | 2/32 |

There were 29 partial calls across 19 cases. One partial call shared a terminal callee name with the answer. It remained incomplete under both variants. The remaining-bytes variant completed two calls by adding two lines. The eviction variant completed 23 calls by adding 69 lines and removing 71 lines across 14 cases. Eviction changed the raw model output in five cases. Neither variant gained or lost a first-statement or full-output match. The four RepoEval cases that previously lost their first-statement match with usage examples kept their original Memora evidence under both policies.

The two variants share a newly generated output where their evidence is byte-identical. They reuse 47 baseline outputs and one new output across 64 candidate runs. The remaining 16 prompts were run through llama.cpp build 12977 with the same seed, sampling settings, surrounding source, and generation cap as the usage comparison.

This is an offline replay of outcomes already seen in the previous study. It measures only one language, one model, and one byte cap. The planner can expand only a call for which the original excerpt contains a line, and only one of the 29 candidates matched the answer's terminal callee name. The next testable question is whether relationship-aware candidate generation finds more useful evidence on fresh repositories. A live implementation would also need to validate newly read source through the runtime's source checks and enforce its token budget.

- [Per-case scores for the two new variants](completion-preserve-generation.tsv)
- [Per-case candidates, retained prompt reuse, and changed source coordinates](completion-preserve-coordinates.tsv)
- [Baseline and Auggie per-case scores](completion-usage.tsv)

## Reproduce

Start with the captures and FIM outputs from the [usage comparison](completion-usage.md). Use its masked checkouts and local inference server. Run the commands from this directory.

```sh
python3 -B -m unittest discover -p test_completion_preserve.py
python3 completion_preserve.py prepare \
  --captures /tmp/usage-captures.jsonl --outputs /tmp/usage-fim.jsonl \
  --snapshots /tmp/usage-benchmark/snapshots \
  --captures-out /tmp/preserve-captures.jsonl --pending /tmp/preserve-pending.jsonl \
  --reused /tmp/preserve-reused.jsonl
python3 completion_usage.py generate --fim --captures /tmp/preserve-pending.jsonl \
  --url http://127.0.0.1:19643 > /tmp/preserve-generated.jsonl
python3 completion_preserve.py combine --captures /tmp/preserve-captures.jsonl \
  /tmp/usage-fim.jsonl /tmp/preserve-reused.jsonl /tmp/preserve-generated.jsonl \
  > /tmp/preserve-outputs.jsonl
python3 completion_usage.py score --captures /tmp/preserve-captures.jsonl \
  --outputs /tmp/preserve-outputs.jsonl > /tmp/preserve-generation.tsv
awk -F '\t' 'NR == 1 || $4 ~ /^complete_with_/' /tmp/preserve-generation.tsv \
  > completion-preserve-generation.tsv
python3 completion_preserve.py report --captures /tmp/preserve-captures.jsonl \
  > completion-preserve-coordinates.tsv
```
