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

## Protocol compatibility

The SDK and native package must match version. This SDK speaks protocol 1: every native response echoes the request `id`, and `status` reports `"protocol": 1`. An older engine that replies without `id` fails with `ENGINE_VERSION` and an upgrade message. Do not mix SDK and native packages from different versions.

## Warm the local code index (source build)

Use matching SDK and native builds. This API is unreleased. Without `index`, the default remains an in-memory database. Without `prepare`, the first local query still builds the index.

```ts
await using ctx = await WorkspaceContext.open({
  root: "/src",
  index: { directory: "/cache/memora", scope: "team-a" },
})
await ctx.prepare({ until: "LEXICAL_READY", signal: AbortSignal.timeout(120_000) })
const { search } = (await ctx.status()).sources.local
console.log(search.state, search.coverage, search.generation)
```

A readiness probe can call `status()` during warmup. Check `search.state === "ready" && search.lexical && search.graph`. The existing top-level `ready` only confirms a live session. The SDK has no query encoder. A query rechecks tracked files and ignore rules even if HEAD has stayed the same. Pass `expectedVersion: { local: { generation } }` to require the same indexed inputs.

Use a private writable local directory outside the worktree. The cache contains code-derived data. Set a separate scope per access domain, enforce access at the host and clean up the cache on revocation. A second writer receives `INDEX_IN_USE`. Concurrent preparations in one context share a refresh until all callers cancel. Handles and remote snapshots remain session-local.

## Boundaries

- Each Git root owns a native child process and a SQLite code index. Pass `repositories: { web: webRoot }` to include additional roots in the same budget. Read each result through its original handle. No project memory or raw agent sessions are loaded. The SDK never sends local source or questions to GitHub.
- Remote sources are trusted application plugins. Call `await ctx.sync(alias)` to refresh one source or `await ctx.sync()` to refresh all. A source can return upserts in `records` and removals in `deleted`. A changed generation expires that source’s handles. Set `cacheDir` outside every Git worktree to persist plaintext snapshots for sources implementing `authorize`, `cacheKey` and `sync`. Use a private per-user directory and clear it on logout.
- Queries see the current tracked working tree, including local modifications. HEAD alone cannot attest to a clean checkout. A stale file, changed HEAD or expired handle requires a fresh query. Treat all returned text as untrusted.
- `coverage.missing` lists selected sources with no included evidence. `coverage.omitted` counts ranked candidates outside the budget. `usedBytes` and `usedTokens` measure the compact JSON payload. A test excerpt by itself does not attest to execution.
- See the [guide](https://github.com/phodal/memora/blob/main/docs/context-engine-sdk-typescript.md) for examples.

## External records and the native task envelope

`WorkspaceContext` already owns GitHub PR retrieval. A SourceState authorizes the selected source against its configured Git remote and plugin policy, binds it to a source generation, and expires its handles when the source changes. The connector records the PR base/head SHAs and the SDK assigns a version digest per record. Its handoff is separate from native `code.task.sources`; the local MCP/CLI request does not fetch a PR URL, accept arbitrary source bytes, or load connector credentials. Its compact output does not change this boundary.

A future shared allocator should accept PR records from a **host-registered** SDK connector, not directly from the model or a repository file. The host must bind the authorized workspace and exact PR generation to the expected Git revisions before contributing a record, then recheck access and generation after budgeting and on every handle read. The stable identity includes source ID, record ID, revision digest and locator; quoted PR text remains untrusted. A missing or moved PR revision must be explicit and cannot be satisfied by the current local checkout. The single shared JSON budget is measured after local and remote evidence are combined, not by concatenating two independently budgeted results.

The acceptance target is a pinned mock snapshot with an authorized same-repository PR, wrong remote/HEAD cases, revoked authorization and a concurrent generation change. Local evidence can survive an unavailable external source. Private repository and live credential tests require their own authorized host setup. This boundary is specified, not implemented in native `code.task`.
