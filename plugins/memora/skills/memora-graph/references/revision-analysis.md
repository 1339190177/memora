# Compare Git revisions

Keep two separate rows, one per requested revision. Record entry guard, inputs, actual callee and effect for each. Compare those rows before describing anything as common. Uncommitted edits are outside a two-commit comparison. Do not spend further calls resolving an already confirmed commit or fetching the same snippet.

Start with a file-scoped `code.def` on each side if the symbol is known. Pass Git refs directly, including `HEAD^` or `HEAD`. Check the resolved commit and read the returned `snippet`. With a unique match, recent servers return up to 40 lines and 3,000 characters from that commit. Follow the actual callee in each version using the same revision. Never fill missing historical lines from the working tree or assume a helper with a similar name ran. When the name is unknown, use a current lookup to find a candidate, then verify it against both revisions. Issue each Git read as a standalone command in the target root. Read the body beyond the signature before claiming a behavior changed. A current test name or comment cannot establish prior behavior.

- For two refs, run `memora code diff --base BASE --head TIP` from the target root. For a single commit compared with its first parent, use `memora code commit REV`. Check the reported revisions and changed paths. If the host allows individual reads, issue commands separately so the history check can succeed independently of other operations.
- Inspect a definition on each side with `code.def {"symbol":"NAME","file":"PATH","revision":"BASE"}`, then use the tip ref and its actual path. The baseline name or file can differ after a rename. Check the surrounding lines with `git show BASE:PATH` and `git show TIP:PATH` where available.
- To establish removed callers or old dependencies, use `memora code neighbors NAME --file PATH --head BASE --direction in` on the side where the symbol exists. For additions inspect the tip. For changes compare both sides with consistent path rules. Separate a missing match due to exclusions from a deletion.
- To assess a regression, match the changed guard to an observable outcome and compare the relevant test on both sides. Check whether a test was added or simply moved.

For a boundary regression, reconstruct the initial fixture, the operation and the expected result for each test. Check both the value supplied to the guard and the value asserted afterwards. Identical fallback results can have different causes.

Cite revision-qualified paths for historical claims. If the CLI is blocked, try the read-only revision field on MCP. If only one side is available, describe that version and identify the comparison still unverified.
