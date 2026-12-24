# Stopping with an explicit cross-file call location

This replay compares the 2 KB and 4 KB pages produced by the opt-in call-site packer. The Python captures come from the final #233 run. The Go captures use source revision `df8f65b`. The 100 distinct call sites span eight Python and five Go repositories. English and Chinese versions share the same source coordinates.

The rule reads the inline location from the query and looks for a unique extracted edge at that line in the captured search result. It stops when the 2 KB page contains the line and all nonblank lines of the edge's target declaration. The answer labels score the decision after it is made. The rule sees the search preview, which can omit indexed edges, and checks the anchored line alone. Some calls span multiple lines. The live packer has access to the stored edges and parses the exact call span, so its stopping decision would need separate validation.

The controls always take the 4 KB page, stop when the leading function is complete, stop randomly with the same expected byte savings, or use the answer labels to identify every sufficient 2 KB page. The last arm estimates the available savings on these captures.

| Set | Budget family | Early stops EN / ZH | Bytes saved EN / ZH | Tokens saved EN / ZH | Complete pairs lost EN / ZH |
| --- | --- | ---: | ---: | ---: | ---: |
| RepoEval Python, 64 calls | Bytes | 10 / 11 | 8.2% / 8.5% | 8.2% / 8.3% | 0 / 0 |
| RepoEval Python, 64 calls | Bytes and tokens | 10 / 11 | 7.9% / 8.6% | 7.9% / 8.5% | 0 / 0 |
| Go transfer, 24 calls | Bytes | 4 / 4 | 9.3% / 10.0% | 9.4% / 9.9% | 0 / 0 |
| Go transfer, 24 calls | Bytes and tokens | 4 / 4 | 6.8% / 10.5% | 7.3% / 10.9% | 0 / 0 |
| Go holdout, 12 calls | Bytes | 2 / 3 | 8.0% / 13.2% | 8.2% / 13.2% | 0 / 0 |
| Go holdout, 12 calls | Bytes and tokens | 2 / 3 | 8.3% / 12.7% | 8.6% / 12.5% | 0 / 0 |

All early responses under the anchored rule contained both gold ranges. In Python, the lead-function rule lost one 4 KB hit in each language and budget family. Equal-byte random stopping would lose 1.42 to 1.99 complete pairs per Python subgroup in expectation. On the Go holdout every 2 KB page already has the answer, so the random comparison provides no evidence about robustness there.

The anchored rule stopped on 18 distinct calls after pooling languages and caps. Only three were from the two held-out repositories. With three independent stops and zero failures, the one-sided 95% binomial upper bound would still be 63%. Repository clustering further limits extrapolation. This suite has positive examples with an explicit coordinate. Calibration needs fresh negative and ambiguous cases and a repository-level split, including tasks that require tests, history, or rules.

On HCL and Chi, 96 probes at 2 KB and 512 tokens covered excluded coordinates, excluded targets, two affirmative coordinates, and coordinates inside Markdown quotations. The live packer produced identical pages with its flag on and off, and the replay rule issued no stops. These variants reuse the same 12 call sites, so additional independent negatives are still needed.

A two-request implementation would first spend the time to fetch the small page and then fetch the large page on fallback. Adding the captured latencies for such a policy puts median latency at 155–346 ms across the subgroups, compared with 74–199 ms for always fetching the wide page. Production evaluation should pack both candidates from a shared search and source plan, then measure latency directly.

## Reproduce

Use the live captures from the [dependency evaluation](README.md). The replay reconciles each excerpt with the checkout and checks the serialized byte count and cl100k_base count. It reports the controls and latency estimates to stderr and emits one row per language and budget family to stdout. Use the same pinned tiktoken version as the dependency evaluation.

```sh
python3.12 anchored_stopping.py /path/to/python-snapshots cases.jsonl /path/to/python-capture.jsonl > anchored-stopping-python.tsv
python3.12 anchored_stopping.py /path/to/go-transfer go-cases.jsonl /path/to/go-capture.jsonl > anchored-stopping-go.tsv
python3.12 anchored_stopping.py /path/to/go-holdout go-holdout-cases.jsonl /path/to/go-holdout-capture.jsonl > anchored-stopping-holdout.tsv
```

- [Python per-case replay](anchored-stopping-python.tsv)
- [Go transfer per-case replay](anchored-stopping-go.tsv)
- [Go holdout per-case replay](anchored-stopping-holdout.tsv)

Run the negative probes on the same HCL and Chi snapshots. The script emits one JSON row per query with the page-difference and replay-stop flags.

```sh
python3.12 anchored_probes.py --snapshots /path/to/go-holdout --cases go-holdout-cases.jsonl --work /tmp/stopping-probes --binary /path/to/memora
```
