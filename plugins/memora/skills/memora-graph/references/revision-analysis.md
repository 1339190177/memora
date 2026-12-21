# Compare Git revisions

Identify base, tip and working tree. Use only the requested pair. Uncommitted edits are outside a two-commit comparison.

- For two refs, run `memora code diff --base BASE --head TIP` from the target root. For a single commit compared with its first parent, use `memora code commit REV`. Check the reported revisions and changed paths. If the host allows individual reads, issue commands separately so the history check can succeed independently of other operations.
- Inspect a definition on each side with `code.def {"symbol":"NAME","file":"PATH","revision":"BASE"}`, then use the tip ref and its actual path. The baseline name or file can differ after a rename. Check the surrounding lines with `git show BASE:PATH` and `git show TIP:PATH` where available.
- To establish removed callers or old dependencies, use `memora code neighbors NAME --file PATH --head BASE --direction in` on the side where the symbol exists. For additions inspect the tip. For changes compare both sides with consistent path rules. Separate a missing match due to exclusions from a deletion.
- To assess a regression, match the changed guard to an observable outcome and compare the relevant test on both sides. Check whether a test was added or simply moved.

Cite revision-qualified paths for historical claims. If the CLI is blocked, try the read-only revision field on MCP. If only one side is available, describe that version and identify the comparison still unverified.
