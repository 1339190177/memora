# Evidence retrieval holdout plan

Before candidate development, draw one small return-expression task and one indexed direct-caller task per project from four separate repositories outside the prior 32 prompts. The draw uses a random seed, stable symbol order, unique names, no test targets and a bounded set of indexed callers. The eligibility filters favor short functions and unambiguous names. Questions and answer keys remain unopened until the implementation is committed. Publish the seed and held-out tasks afterwards. No retries to improve scores or changes based on the holdout. Use both loopback backends, same weights, native tools, no system message and identical original preamble. Run both the #120 and candidate clients against each question. Keep failed answers in the denominator.

| File | SHA-256 |
|---|---|
| code-holdout.tsv | 12cf130bffce0b3f4b03212c5db333ee0119acf0faffe88c8e1be8b407ccb9d0 |
| anchors.txt | 90c35df9069a030256b2d6f2f83bff77771f510f2b2a73e96e1fc8f3dbdd1c93 |

Use the existing combined-report rubric. A behavior pass requires a correct explanation in model prose plus the symbol, path, definition and return-expression lines with the actual expression. Accept equivalent wording. No credit for a table alone. A graph pass requires the exact indexed caller set, names, paths, lines and resolutions. Reject unsupported extra claims. Report the 120-word limit separately, counting word-bearing tokens split by whitespace and table boundaries. Diagnose the first material gap separately from secondary defects. Record both gains and regressions.
