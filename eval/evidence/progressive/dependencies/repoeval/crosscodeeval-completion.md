# Completing masked calls across 16 CrossCodeEval repositories

This study freezes one Python case from each of 16 repositories absent from the RepoEval runs. It uses the [CrossCodeEval data release](https://github.com/amazon-science/cceval/tree/40c68d2b7ca2a8eae95d901ac80e6a540a84a53d) at commit `40c68d2`. The archive SHA-256 is `d65c0316f63df3434deac3b67ae95478cbe00c706c14ff1a91e1173619962b88`.

The sampler orders repositories and items by a hash of their identifiers. It checks that the official line with its prefix restored matches the pinned source and forms a unique, complete statement containing a call. The replacement must preserve Python syntax and line numbers. The sampler skipped one unavailable snapshot and one with no eligible statement before reaching 16 cases. The [frozen manifest](crosscodeeval-cases.jsonl) lists the exact commits, trees, files, and line numbers.

To match the [RepoEval usage study](completion-usage.md), this adaptation removes the entire statement before indexing and uses exact ASTs for scoring. CrossCodeEval's published line completion setup retains the visible prefix. Here, the models receive the same preceding and following source, and each retrieval arm gets up to 4,096 bytes of verified excerpts. The capture used Memora source revision `df8f65b` and a fresh Auggie 1.3.1 retrieval after confirmed indexing for every case. Generation used llama.cpp build 12977 and the same Qwen2.5-Coder-7B-Instruct quantization and settings as the RepoEval study. All 96 prompts fit the model context.

## One-hop candidates

The prototype resolves direct imports behind calls already visible in the preceding and following prompt. It reuses this suite's static resolver and requires an unambiguous declaration in another file. It deduplicates targets and orders them by the distance of the nearest visible call to the hole. Each declaration enters as a whole range if it fits. The packer then fills the remaining space from Memora's ranked excerpt. It uses the same packing procedure as the usage-priority control, with a different source of candidates.

| Evidence | Complete same-name usage | First statement exact | Full output exact | Exact set of call names in first statement |
| --- | ---: | ---: | ---: | ---: |
| None | 0/16 | 3/16 | 1/16 | 8/16 |
| Memora | 9/16 | 4/16 | 1/16 | 9/16 |
| Memora with usage examples first | 9/16 | 3/16 | 0/16 | 8/16 |
| Memora with nearby call targets first | 9/16 | 4/16 | 1/16 | 9/16 |
| Auggie | 9/16 | 4/16 | 2/16 | 9/16 |
| Usage control with answer call names | 14/16 | 4/16 | 0/16 | 9/16 |

Auggie gained one first-statement match over Memora on `project_cc_python/3351` and lost one on `project_cc_python/4945`. Usage priority gained `3351` and lost `1763` and `4945`. The one-hop prototype found four complete target declarations across three cases. One declaration shared a terminal call name with the answer. The prototype changed the evidence for all three cases and preserved all per-case exact scores. It displaced 15 original lines on one case. The other two retained all original coordinates.

The direct-import resolver handles calls to top-level functions. The sample is small and covers one language, one model, and one byte cap. To test a broader relationship signal, retain the official visible prefix and evaluate whether the receiver's resolved declaration improves candidate recall before testing reranking or budget selection.

[Per-case completion scores](crosscodeeval-completion.tsv) · [Per-case one-hop coverage](crosscodeeval-hops.tsv)

## Reproduce

Run these commands from this directory with a Memora binary for the recorded revision and Auggie 1.3.1 on the path. The [RepoEval usage study](completion-usage.md) gives the model file hashes and local server setup.

```sh
trial=/tmp/memora-crosscodeeval
mkdir -p "$trial"
python3 crosscodeeval_freeze.py --frozen crosscodeeval-cases.jsonl --snapshots "$trial/snapshots"
python3 completion_usage.py capture --snapshots "$trial/snapshots" \
  --cases crosscodeeval-cases.jsonl --work "$trial/work" --binary /path/to/memora \
  > "$trial/captures.jsonl"
python3 crosscodeeval_hops.py --captures "$trial/captures.jsonl" \
  --snapshots "$trial/work/snapshots" --trace crosscodeeval-hops.tsv > "$trial/hops.jsonl"
while IFS= read -r case_row; do
  printf '%s\n' "$case_row" > "$trial/case.jsonl"
  python3 completion_usage.py generate --fim --captures "$trial/case.jsonl" \
    --url http://127.0.0.1:19643 || exit
done < "$trial/hops.jsonl" > "$trial/fim.jsonl"
python3 completion_usage.py score --captures "$trial/hops.jsonl" \
  --outputs "$trial/fim.jsonl" > crosscodeeval-completion.tsv
python3 -B -m unittest discover -p test_crosscodeeval_hops.py
```

To reproduce sample selection, run `crosscodeeval_freeze.py --dataset /path/to/crosscodeeval_data.tar.xz --snapshots "$trial/snapshots"`. The frozen manifest avoids dependence on the current availability of candidate repositories outside the sample.
