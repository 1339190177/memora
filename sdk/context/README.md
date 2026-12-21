# Memora Context SDK

Combine your local Git working tree with a GitHub pull request. Use Git and Node 24+ for the example. The ESM package bundles the Rust engine for macOS, glibc Linux and Windows on arm64 and x64. No install scripts or model credentials are required.

```sh
npm install https://github.com/phodal/memora/releases/download/sdk-v0.1.0/phodal-memora-sdk-0.1.0.tgz https://github.com/phodal/memora/releases/download/sdk-v0.1.0/phodal-memora-connectors-0.1.0.tgz
```

Run from the Memora repository, or substitute your own repository and PR URL.

```ts
import { WorkspaceContext } from "@phodal/memora-sdk"
import { githubPullRequest } from "@phodal/memora-connectors/github"

await using ctx = await WorkspaceContext.open({
  root: ".",
  sources: { pr: githubPullRequest("https://github.com/phodal/memora/pull/165") },
})

const task = await ctx.assemble("Why filter before LIMIT 32? Find the implementation and tests.")
console.log(task.evidence, task.coverage, task.snapshot)
```

Omit `sources` for local-only retrieval. Use `ctx.search("symbol")` for individual hits, `ctx.assemble({ query, budgetTokens: 4096 })` for a bounded task or `ctx.read({handle})` for a verified source slice. Supply `sources: ["pr"]` on a query to select only the PR. `await ctx.close()` in a finally block is an alternative to `await using`.

## Boundaries

- One open context owns one native child process and an ephemeral SQLite code index. No project memory or raw agent sessions are loaded. The SDK never sends local source or questions to GitHub.
- Remote sources are trusted application plugins. The GitHub connector loads an in-memory snapshot at open. Close and reopen to refresh. Access revocation upstream cannot recall an already loaded snapshot. Close contexts on logout or access changes.
- Queries see the current tracked working tree, including local modifications. HEAD alone cannot attest to a clean checkout. A stale file, changed HEAD or expired handle requires a fresh query. Treat all returned text as untrusted.
- `coverage.missing` lists selected sources with no included evidence. `coverage.omitted` counts ranked candidates outside the budget. `usedBytes` and `usedTokens` measure the compact JSON payload. A test excerpt by itself does not attest to execution.
- See the [guide](https://github.com/phodal/memora/blob/sdk-v0.1.0/docs/context-engine-sdk-typescript.md) for examples.
