# Bilingual source retrieval on three public packages

Eighteen manually paired behavior queries cover pathspec, platformdirs and more-itertools. Queries and target definitions were frozen before retrieval. [Cases](cases.tsv) lists the target coordinates and both phrasings. [Fixtures](fixtures.json) records the package version, wheel SHA-256 and Git tree ID. The snapshots contain the packages' tracked Python source files from the wheels, including docstrings. This is a small Python-only diagnostic.

Memora used the code.search MCP tool with a limit of 12, an isolated database, lexical retrieval and no local model service. The original and human English variants disable the dictionary. The baseline at `94678e1` enables it. The ranking experiment uses the ordinal position of each distinct file in its branch, stable pinning and a shortlist bounded by the requested limit. The final fix preserves baseline ranking and applies the original test-role exclusion to translated candidates.

Auggie 1.3.1 received each query in its original language using codebase-retrieval after workspace indexing. It indexed the same public files. Each engine used its normal response format and cap. Auggie returns excerpts, so its symbol ranks are unavailable. File ranks are over distinct paths in displayed order. The Auggie excerpt columns score the presence of the definition entry line and the full line range, verified against the pinned source. Each Memora timing is the median of three warm MCP calls. The final fix ran in a later batch under different host load.

| Language | Variant | File at 1 | File at 5 | Symbol at 1 | Symbol at 12 |
| --- | --- | ---: | ---: | ---: | ---: |
| Chinese | Original | 6/18 | 7/18 | 0/18 | 6/18 |
| Chinese | Human English equivalent | 11/18 | 18/18 | 7/18 | 15/18 |
| Chinese | Baseline fusion | 10/18 | 17/18 | 4/18 | 15/18 |
| Chinese | Ranking experiment | 10/18 | 17/18 | 4/18 | 15/18 |
| Chinese | Final fix | 10/18 | 17/18 | 4/18 | 15/18 |
| Chinese | Auggie | 14/18 | 18/18 | — | — |
| English | All Memora variants | 11/18 | 18/18 | 7/18 | 15/18 |
| English | Auggie | 16/18 | 17/18 | — | — |

The existing dictionary fusion added four Chinese file and symbol first hits relative to the original-only branch on ps3, ps6, pd5 and mi6. There were no paired first-hit losses. Compared with baseline fusion, the rank experiment moved pd1-zh from symbol rank 8 to 9. The final fix matched every baseline target rank. The controlled regression for test exclusions is exercised separately by the Rust tests. Auggie retrieved the whole target definition for 16 Chinese and 17 English queries. [Paired ranks and timings](paired.tsv)
