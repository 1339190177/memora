# Cross-file calls under a source budget

This suite contains 64 distinct call sites from eight Python projects, each queried in English and Chinese. Four call sites come from RepoEval API completion items. The other 60 come from static extraction on the same official snapshots. The prompts name the caller, file and line. They ask for the call and its implementation. They do not name the callee. The metric requires the whole call expression and every nonblank line of the target declaration to match the checked-out source. [Frozen cases](cases.jsonl)

The [RepoCoder release](https://github.com/microsoft/CodeT/tree/35f54d60b152cc31d134b788e702878ad613d9f7/RepoCoder) supplies the archives. The eight source archives contain Apache-2.0 license files except for PyTorch RL, which contains an MIT license file. The committed manifest and metrics contain coordinates and symbols. The source snapshots and raw provider excerpts remain outside this repository.

## Native capture and Auggie

On the same Memora binary, the existing experimental suffix exchange produced identical pages with the flag on and off across 512 pairs. A second build admitted more task modes and again produced identical pages within its own 512 pairs. Across the two builds, 30 baseline pages differed. The table and offline replay use the first capture. The search call found every labeled caller among the first 12 function and other symbol hits. At the requested line, 47 English and 48 Chinese queries had a unique explicit-import edge matching the label.

Auggie 1.3.1 supplied 128 fresh retrieval responses. Both providers searched the same tracked Python snapshots. For the common cap, we render path headers and numbered nonblank lines in provider order and take the byte prefix. Native Memora also enforces its JSON envelope budget. The full Auggie excerpt column uses the entire response, with a median raw length of 19,942 bytes.

| Language | Byte cap | Memora common cap | Auggie common cap | Auggie full excerpt |
| --- | ---: | ---: | ---: | ---: |
| English | 2,048 | 1/64 | 1/64 | 44/64 |
| English | 4,096 | 2/64 | 3/64 | 44/64 |
| Chinese | 2,048 | 0/64 | 0/64 | 39/64 |
| Chinese | 4,096 | 0/64 | 2/64 | 39/64 |

At 4 KB, the first file matches the caller in 54 English and 55 Chinese Memora queries. Auggie has 59 and 55. [Native and Auggie pairs](native.tsv)

## Call-site-first replay

The replay receives the file and line already present in the prompt as a structured position. It finds the containing AST statement and looks for one explicit-import edge at that position in the captured search results. It prices the statement and complete callee together, using the same JSON format, source handles and token encoding as the captured page. It then tries the baseline's source records in order with the remaining budget. The held metadata includes the baseline omitted-line count. This validates the source selection and budget in a replay. The live planner still needs to derive and verify the position, enforce current visibility, and issue its own handles.

The four arms are the captured baseline, the statement alone with ranked refill, the statement and callee together with ranked refill, and that same pair while retaining every complete Top 12 function already present in the baseline page. If the initial evidence fails to fit, the replay falls back to the baseline page. It measures each candidate response against both caps when present. It reproduces the original 512 baseline pages before making substitutions.

| Language | Cap | Baseline | Statement first | Statement and callee | With complete functions retained |
| --- | --- | ---: | ---: | ---: | ---: |
| English | 2,048 bytes | 1 | 1 | 31 | 27 |
| English | 2,048 bytes and 512 tokens | 0 | 0 | 27 | 25 |
| English | 4,096 bytes | 2 | 2 | 42 | 38 |
| English | 4,096 bytes and 1,024 tokens | 2 | 2 | 42 | 37 |
| Chinese | 2,048 bytes | 0 | 0 | 32 | 28 |
| Chinese | 2,048 bytes and 512 tokens | 0 | 0 | 28 | 26 |
| Chinese | 4,096 bytes | 0 | 0 | 43 | 38 |
| Chinese | 4,096 bytes and 1,024 tokens | 0 | 0 | 43 | 36 |

At 4 KB, the statement-only arm finds the requested call in 62 of 64 queries in each language. The baseline finds it in 24 English and 25 Chinese queries. Pairing the statement and callee without preservation drops 16 complete retrieved functions across the English cases and 14 across the Chinese cases. The preservation arm retains all of them, including all 19 originally complete callers per language. [Per-case replay](replay.tsv)

## Early stopping replay

With preservation enabled, the replay selects the 2 KB page when the call and callee pair fits. Otherwise it selects the corresponding 4 KB page. It captures full coverage in every early-stop case observed in this suite and keeps all the 4 KB pair-coverage gains.

| Language | Cap family | Early stops | Byte savings | Token savings |
| --- | --- | ---: | ---: | ---: |
| English | Bytes | 27/64 | 22.0% | 21.5% |
| English | Bytes and tokens | 25/64 | 20.0% | 19.4% |
| Chinese | Bytes | 28/64 | 22.3% | 21.9% |
| Chinese | Bytes and tokens | 26/64 | 20.3% | 19.9% |

At 25–28 early stops per subgroup, zero observed failures still permits a one-sided 95% upper failure bound of roughly 10–11% even under independent sampling. The two languages share the same calls, and the cases cluster by repository. The suite measures code evidence, with generation success, negatives, ambiguous locations, and cross-language source support still awaiting separate evaluation. [Per-repository stopping replay](stopping.tsv)

## Reproduce

Use Python 3.12 and the pinned directory in the release above to obtain the following archives.

| Archive | SHA-256 |
| --- | --- |
| datasets/datasets.zip | `aa059c51491278bbabc17f97fe8822f4910e7d0300275f4f073db2554b5f76f2` |
| repositories/line_and_api_level.zip | `a8ecbf4a7414024f7f2e2f9def3c3a7a36cf713548bb9e606dcf710b3f3e59c6` |

Run these commands from this directory, with paths appropriate to the local checkout. The lexical Memora run uses an isolated database and strips inherited `MEMORA_*` settings before applying its own flags. Auggie requires its CLI on PATH and an authenticated account authorized to index the public snapshots.

```sh
python3.12 freeze.py /path/datasets.zip /path/line_and_api_level.zip /tmp/repoeval-snapshots > /tmp/repoeval-cases.jsonl
cmp cases.jsonl /tmp/repoeval-cases.jsonl
python3.12 capture.py /tmp/repoeval-snapshots /tmp/repoeval-memora --binary /path/to/memora > /tmp/repoeval-memora.jsonl
python3.12 capture.py /tmp/repoeval-snapshots /tmp/repoeval-auggie --auggie --auggie-languages en,zh > /tmp/repoeval-auggie.jsonl
python3.12 score.py /tmp/repoeval-snapshots /tmp/repoeval-memora.jsonl --auggie /tmp/repoeval-auggie.jsonl > /tmp/repoeval-native.tsv
python3.12 -m venv /tmp/repoeval-replay
/tmp/repoeval-replay/bin/python -m pip install blake3==1.0.12 tiktoken==0.14.0
/tmp/repoeval-replay/bin/python replay.py /tmp/repoeval-snapshots /tmp/repoeval-memora.jsonl > /tmp/repoeval-replay.tsv
python3.12 stopping.py /tmp/repoeval-replay.tsv > /tmp/repoeval-stopping.tsv
```

The original Memora arm uses the opt-in prototype at `f1a53a8`, whose base tree matches `ebd5527`. The statement and callee pair tests the retrieval/expansion split described by [Late Code Chunking](https://aclanthology.org/2026.acl-short.64/). The stopping replay tests coverage of explicitly requested evidence, following the sufficiency distinction in [Sufficient Context](https://arxiv.org/abs/2411.06037).
