# Compare Git revisions

Compare the relevant inputs, decisions, callees and effects at each requested revision. Uncommitted edits are outside a two-commit comparison. Do not spend further calls resolving an already confirmed commit or fetching the same snippet.

For known symbols, a file-scoped `code.def` can resolve the implementation on each side. Pass Git refs directly, including `HEAD^` or `HEAD`. Check the resolved commit and read the returned `snippet`. Check the excerpt boundaries for omissions. Follow the actual callee in each version using the same revision. Never fill missing historical lines from the working tree or assume a helper with a similar name ran. When the name is unknown, use a current lookup to find a candidate, then verify it against both revisions. Read the body beyond the signature before claiming a behavior changed. A current test name or comment cannot establish prior behavior.

- For two refs, run `memora code diff --base BASE --head TIP` from the target root. For a single commit compared with its first parent, use `memora code commit REV`. Check the reported revisions and changed paths.
- Inspect a definition on each side with `code.def {"symbol":"NAME","file":"PATH","revision":"BASE"}`, then use the tip ref and its actual path. The baseline name or file can differ after a rename. Check the surrounding lines with `git show BASE:PATH` and `git show TIP:PATH` where available.
- To establish removed callers or old dependencies, use `memora code neighbors NAME --file PATH --head BASE --direction in` on the side where the symbol exists. For additions inspect the tip. For changes compare both sides with consistent path rules. Separate a missing match due to exclusions from a deletion.
- To assess a regression, match the changed guard to an observable outcome and compare the relevant test on both sides. Check whether a test was added or simply moved.

For a boundary regression, reconstruct the initial fixture, the operation and the expected result for each test. Check both the value supplied to the guard and the value asserted afterwards. Identical fallback results can have different causes.

Cite revision-qualified paths for historical claims. If the CLI is blocked, try the read-only revision field on MCP. If only one side is available, describe that version and identify the comparison still unverified.
