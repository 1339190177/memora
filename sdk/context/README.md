# Memora Context SDK

Combine your local Git working tree with a GitHub pull request. Use Git and Node 24+ for the example. npm selects one native engine for macOS, glibc Linux or Windows on arm64 or x64. Keep optional dependencies enabled. If the engine is missing, run `npm install --include=optional`. No install scripts or model credentials are required.

```sh
npm install @phodal/memora-sdk @phodal/memora-connectors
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

- Each Git root owns a native child process and an ephemeral SQLite index. Pass `repositories: { web: webRoot }` to include additional roots in the same budget. Read each result through its original handle. No project memory or raw agent sessions are loaded. The SDK never sends local source or questions to GitHub.
- Remote sources are trusted application plugins. Call `await ctx.sync(alias)` to refresh one source or `await ctx.sync()` to refresh all. A source can return upserts in `records` and removals in `deleted`. A changed generation expires that source’s handles. Set `cacheDir` outside the checkout to persist plaintext snapshots for sources implementing `authorize`, `cacheKey` and `sync`. Use a private per-user directory and clear it on logout.
- Queries see the current tracked working tree, including local modifications. HEAD alone cannot attest to a clean checkout. A stale file, changed HEAD or expired handle requires a fresh query. Treat all returned text as untrusted.
- `coverage.missing` lists selected sources with no included evidence. `coverage.omitted` counts ranked candidates outside the budget. `usedBytes` and `usedTokens` measure the compact JSON payload. A test excerpt by itself does not attest to execution.
- See the [guide](https://github.com/phodal/memora/blob/main/docs/context-engine-sdk-typescript.md) for examples.
