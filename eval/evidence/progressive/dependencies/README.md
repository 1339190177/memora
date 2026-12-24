# Budgeting a direct dependency

The experiment uses the source tree of Memora merge `ebd5527`. The local parent `e43fbef` has the same Git tree. The fixture set contains 120 queries in nine repositories and four byte and token caps. The [scoped packing evaluation](../scoped/README.md) describes the fixture split. The lexical MCP capture used the same binary for the baseline and experimental settings. The disabled setting reproduced the earlier source pages in all 480 pairs.

The replay compares a pure addition, exchange with a contiguous suffix in packing order, and exchange with any unprotected trailing coordinates. It uses actual BLAKE3 handles, JSON sizes and cl100k_base token counts. The 43 queries with extracted outgoing edges contribute 172 responses. The replay requires a complete caller and the complete callee within a verified 16 KB response. It preserves the first source record, every complete retrieved function, selected test and document lines, and existing direct-call evidence.

| Cap | Eligible missing callees | Add | Contiguous suffix | Any unprotected lines |
| --- | ---: | ---: | ---: | ---: |
| 2,048 bytes | 10 | 1 | 3 | 5 |
| 2,048 bytes and 512 tokens | 6 | 0 | 1 | 3 |
| 4,096 bytes | 10 | 0 | 4 | 8 |
| 4,096 bytes and 1,024 tokens | 13 | 1 | 4 | 9 |

The contiguous suffix exchange removes 73 existing source lines and gains one complete target. It preserves all covered target lines. The unrestricted exchange removes 210 lines and drops five previously covered target lines in each 4 KB setting, both on the same librosa query. [Per-response replay](replay.tsv)

The native prototype exchanges whole ranked blocks and also protects selected graph, companion and explicit evidence. It calls the final response budget checker with retained history and the candidate source page. Three of 480 responses gain a complete dependency and each uses remaining capacity. All three preserve their original source coordinates. First-file and complete target coverage match the baseline at every cap. The prototype uses the existing graph provenance categories and carries no language or repository lookup rules. The tested experiment uses `MEMORA_EVAL_DIRECT_DEPENDENCY=1`. The checked-in prototype also excludes pre-prefix lines already skipped by source packing. The 172 trace replays all began at offset zero, and a regression test exercises the skipped-prefix case. [Native pairs](native.tsv)

| Cap | Complete target | First source file | Complete direct dependencies |
| --- | ---: | ---: | ---: |
| 2,048 bytes | 30 → 30 | 57 → 57 | 6 → 7 |
| 2,048 bytes and 512 tokens | 25 → 25 | 60 → 60 | 5 → 5 |
| 4,096 bytes | 64 → 64 | 65 → 65 | 21 → 22 |
| 4,096 bytes and 1,024 tokens | 57 → 57 | 63 → 63 | 15 → 16 |

The three changed responses yielded two additional passing branch checks from complete Python declarations. The 4 KB response gains the width-two branch of `sliding_window`. The dual-cap response gains the width-four branch. In librosa, `times_like` still needs `frames_to_samples` through `samples_like`. The checks supply standard imports and execute only complete captured declarations. The complete fixture source passes all three changed-response checks. [Executable checks](behavior.tsv)

The task prompts mostly ask to locate behavior. These results measure source evidence and Python branch reuse on the affected queries. The broader evaluation still needs tasks whose reference answers depend on a particular call edge and a separate patch or completion success measure.
