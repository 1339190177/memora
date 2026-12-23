# Ranking and progressive source selection

The first blind run used candidate `0274ee8` and baseline `adf2630`. The follow-up `e42090e` repeated the same measurements after changes to credential keys, inline identifiers and small response envelopes. The blind results in [before.tsv](before.tsv) and [after.tsv](after.tsv) are keyed by wheel digest, source path and declaration line. Both candidate runs produced the same TSV.

## Fresh Python packages

| Package | Queries | Top 1 | Complete at 2,048 bytes | Complete at 4,096 bytes | Executable at 2,048 / 4,096 |
|---|---:|---:|---:|---:|---:|
| humanize | 12 | 11 | 7 | 9 | 1 / 1 of 1 |
| inflection | 20 | 7 | 18 | 20 | 6 / 8 of 8 |
| jaraco.text | 12 | 12 | 12 | 12 | 6 / 6 of 6 |
| python-string-utils | 39 | 35 | 36 | 35 | no qualifying examples |
| Total | 83 | 65 | 73 | 76 | 13 / 15 of 15 |

Both versions returned the same per-query completion decisions. The sample did not establish a generalization gain. One pre-existing loss across budgets remains in python-string-utils, key `e6ad86a2860e7938`. The larger page has the last two lines of the three-line definition. Retention is conditional on the verified candidate list and fitting the joint selection. It does not guarantee monotonic coverage.

The snapshots contain Python files from pinned distribution wheels. Each query comes from the first documentation paragraph of a public top-level function. We omit empty prompts, direct name mentions and queries copied verbatim into the transformed module. AST serialization removes docstrings and comments. Every returned target line must match the fixture at its reported position. The reuse test restores only the returned lines inside the known target interval, leaving gaps blank. We run the original examples for standalone functions that pass with the reference implementation and fail with a stub. This uses oracle localization and measures executable reuse. It does not evaluate automated patch generation, whole-project tests or the correctness of model answers. No fresh Auggie answers were collected.

### Replay

Use macOS with sandbox-exec, Python 3.15.2 and the CLI build and local embedding model described in [the CodeSearchNet replay](../codesearchnet/README.md). The preparation step downloads digest-pinned archives from PyPI and runs selected third-party code in restricted subprocesses without network, file writes or fork. Use an isolated test machine. Set BASE and CANDIDATE to absolute paths to the two CLI binaries. Run from the project root with an unused output directory.

```sh
out="$(mktemp -d)/fresh"
script=eval/evidence/progressive/blind.py
python3 "$script" "$out"
python3 "$script" "$out" "$BASE" before
python3 "$script" "$out" "$CANDIDATE" after
```

The cases.json SHA-256 for this run was `26046bcc929418ec1f3cdf412766f9122a57b977fe9d40f76ba52848105764bf`. The evaluation deliberately keeps extracted source and raw prompts out of the checked-in measurements.

## Earlier eight-repository diagnostic

The 240 examples were inspected during development. [diagnostics.tsv](diagnostics.tsv) provides the per-query decisions. The matched cap is the cl100k_base length of each recorded Auggie response. First path refers to the first evidence record at this cap. Top 1 measures the returned search definition.

| Revision | Top 1 | Complete 2,048 B | Complete 4,096 B | Matched complete | First path |
|---|---:|---:|---:|---:|---:|
| adf2630 | 150 | 156 | 191 | 234 | 183 |
| 5a537e5 | 149 | 154 | 190 | 234 | 185 |
| e7b4e92 | 149 | 154 | 191 | 234 | 185 |
| 0274ee8 and e42090e | 149 | 156 | 192 | 234 | 187 |
| Recorded Auggie | unmeasured | 73 | 122 | 232 | 191 |

Auggie byte caps truncate the recorded text. Memora generates a separate page for each cap. The two fixed-cap columns measure different procedures. The matched comparison gives a closer cost control. First-path accuracy still trails the recorded comparison by four.

Relative to adf2630, top 1 gained onDocumentKeyPress and lost taitBryanToQuaternion and onDocumentPointerMove. At 2,048 bytes the gains were samples_like, onDocumentKeyPress and makeMatrix4. Losses were taitBryanToQuaternion, applyRotPerspToVec and onDocumentPointerMove. At 4,096 bytes bulk_load and samples_like gained complete coverage and onDocumentPointerDown lost it. The small-to-large loss count fell from one to zero on this suite.

The planner trials a half-sized page within protocol minima for eligible source requests. It retains the union of complete declarations when feasible, re-renders ranges and rechecks the actual response. Tail filling can stop once the two retrieval orders agree on a winner and all candidate definitions and required supporting ranges are present. This conservative test has no calibrated risk estimate. No separate speedup is attributed to stopping. Median task latency in the recorded baseline and frozen runs was 173 to 190 ms at 2,048 bytes, 173 to 192 ms at 4,096 bytes and 202 to 242 ms at the matched cap. These are unpaired wall-clock observations with concurrent workers. Extra packing and machine load both affect time.
