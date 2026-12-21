# Memora Context Connectors

Attach a GitHub.com pull request to a local Memora workspace. Use Node 24+ and Git. The example uses a public pull request.

```sh
npm install https://github.com/phodal/memora/releases/download/sdk-v0.1.0/phodal-memora-sdk-0.1.0.tgz https://github.com/phodal/memora/releases/download/sdk-v0.1.0/phodal-memora-connectors-0.1.0.tgz
```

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

Use `githubPullRequest({owner, repo, number, token})` for authenticated access. Provide the token through your host's secret store. It is sent only to api.github.com. Redirects are refused. The workspace must have a matching GitHub remote. Replace the URL with one from your repository.

The connector reads PR metadata, submitted reviews, inline review comments and issue comments at open. It also requests the first 100 changed files as optional localization evidence. Missing or truncated patches can limit evidence. Test additions from a patch are labeled `test_change` and are not a test run. A local `matched_change` requires a unique match in visible working-tree source.

Requests stop on errors, an inconsistent snapshot or a 32 MiB combined response limit. GitHub pagination provides no transactional snapshot. Reopen to refresh. This is for a single trusted local user. Existing snapshots are not revoked remotely.
