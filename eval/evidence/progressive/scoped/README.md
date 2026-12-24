# Preserve the leading type in source packing

The first search hit for both phrasings of the macOS cache question was the `MacOS` type. The source packer dropped the type from its function queue. Complete methods in the API wrapper and other platform implementations then preceded the requested method. Using the highest-ranked independently retrieved method inside the verified leading type lets that declaration compete for the first allocation. The packer uses the existing statement reservation and byte and token checks. If the method loses that allocation, the original ranks apply.

## Frozen evaluation

The baseline is `82b7199194a8ad875fcdbba8c3f76a3f7422190b`. Both binaries were built with `cargo build --locked --release --no-default-features --features cli --bin memora`. The MCP clients used isolated SQLite indexes, the code dictionary and lexical `code.task` queries with `intent="what"`. Variant order alternated per case and budget. Each pair was captured once per grid. All emitted source lines were reconciled with their frozen files. Every serialized response fit its byte cap and every token-limited response fit its cl100k_base cap.

The 48-query set combines the [36 bilingual package queries](../../bilingual/cases.tsv) and the first six frozen CodeSearchNet IDs each from badger and pannellum. The 72-query holdout uses the last 12 IDs from each of six previously frozen CodeSearchNet repositories. The holdout has no query overlap with the 48-query set. It uses English queries. See [fixture identities](fixtures.tsv), [48-query pairs](paired.tsv) and [72-query pairs](holdout.tsv). The first-file metric uses the first code, test or document entry in `code.task`. The full-declaration metric requires every line in the labeled target.

| Cap | Complete, 48 queries | First file, 48 queries | Complete, 72 queries | First file, 72 queries |
| --- | ---: | ---: | ---: | ---: |
| 2,048 bytes | 7 → 8 | 19 → 23 | 22 → 22 | 33 → 34 |
| 2,048 bytes and 512 tokens | 5 → 6 | 22 → 26 | 19 → 19 | 33 → 34 |
| 4,096 bytes | 21 → 21 | 21 → 26 | 43 → 43 | 38 → 39 |
| 4,096 bytes and 1,024 tokens | 20 → 21 | 19 → 24 | 36 → 36 | 38 → 39 |

On the 48-query set, the full-declaration gain is `pd3-zh` at three caps. English full-declaration coverage matches the baseline. The English counterpart `pd3-en` starts with the target file at every cap. The holdout gains one first file on Qiskit at all four caps. Counts of fully covered direct dependencies of the first ranked function are unchanged at each cap in both sets. Total fully covered candidate counts vary by up to two declarations per cap. There are 22 changed responses among 480 pairs.

The 48-query run's P95 ranged from 128 to 150 ms for baseline and 134 to 198 ms for the scoped packer. In the holdout run, P95 ranged from 162 to 170 ms and 180 to 202 ms. In a second holdout run with three clients, including two running the identical baseline binary, the baseline clients returned identical pages on all 288 pairs. Their P95 still differed by 14 to 44 ms across caps. The scoped packer and the second baseline differed by 4 to 33 ms. The replay therefore measures warm MCP timing under variable host load and does not isolate the packer cost. Both variants use the existing progressive budget trial. The scope change adds no second packing trial.

The previous bilingual Auggie comparison measured file rank from `code.search` and Auggie's native response. Auggie hit the first file in 30/36 queries and Memora in 21/36. The task-pack results above measure the first returned source record. See the [bilingual comparison](../../bilingual/README.md).

For the same 72 English holdout queries, the [Auggie replay](auggie.tsv) renders archived Auggie excerpts and the capped Memora pages as path, line number and nonblank source text. It applies a common byte cap to the rendered streams. At 2 KB, the scoped packer and Auggie cover 23 and 24 complete targets. At 4 KB, they cover 43 and 41. Auggie starts with the target file in 57/72 queries, compared with 34/72 and 39/72 for scoped Memora at the two caps.

## Follow-up experiments

An additive one-hop replay checked 19 missing dependency ranges across the four caps. The complete caller had to be visible and the callee had to exist in the previously captured 16 KB source pool. One candidate fit after estimating wire cost with a same-length handle. An earlier closure replay that allocated space before selecting statements gained four complete dependencies at 4 KB and lost one complete target. These results favor further work on selecting which dependencies earn space.

The [early-stop replay](stopping.tsv) compares serving a 2 KB result with serving a 4 KB result. Requiring two complete leading functions, agreement on the first file, and coverage of their extracted calls stopped on 8/72 holdout queries at the byte-only cap. It saved 5.75% of response bytes and 6.04% of tokens, with complete target coverage falling from 43 to 41. At the dual cap it stopped on 4/72, saved 2.80% of tokens and preserved 36 complete targets. The one-sided 95% upper bound on conditional loss for the dual-cap rule is 52.71% under independent queries. Repository correlations reduce the evidence further. A sequential second MCP call on every non-stop would increase measured total RPC time by about 94% in this replay. The production scope change has no new stopping rule.

## Verify collected responses

`score.py` accepts an MCP capture JSONL and one or more directories containing frozen source trees. Each row includes the case coordinates, search hits, byte and token caps and both timed `code.task` pages. It checks that every case has all four caps and a baseline and candidate response for each cap. It also checks serialized costs and source coordinates, then writes TSV and aggregate statistics. The default candidate label is `anchor`.

```sh
uv run --with tiktoken==0.14.0 python score.py capture.jsonl \
  --cases 48 --source /path/to/packages --source /path/to/codesearchnet > paired.tsv
```
