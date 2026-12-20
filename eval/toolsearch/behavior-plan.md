# Behavior holdout plan

Keep the previous 48 tasks. Draw two functions per new checkout, one with a conditional return and one short function containing a call. Use the original preamble, the same question format for both groups, no tool guidance and no system message. The files stay unopened until candidate code is committed.

- code-behavior.tsv SHA-256 9b9c6a6bdc6d7ada759321515d4602630f394576f8518c45a95c02abca81826e
- keys.jsonl SHA-256 a9503e292487a2bdde15069804c4c5325bd7b2b9f088aab996f718fa827eb7ee

Compare merged #124 against the candidate using Llama 3.1 8B on both local backends. No retries for grading. Count all failures. Require the correct symbol, repository path, definition and decisive statement coordinates, plus model prose explaining the observable behavior, including guards, outcomes and mutations when present. Reject unsupported claims about callees or side effects. No credit for code alone. Report source coverage, behavior and combined grades separately on the holdout. Keep the existing grading rule on the previous tasks and count visible words separately. No tuning on the new questions.
