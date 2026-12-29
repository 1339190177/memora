# 用 TypeScript 联合检索 GitHub PR 和本地代码

Memora TypeScript SDK 0.1.1 · [后续接口提案](context-engine-sdk-api.md)

使用 Node.js 24+ 和 Git。npm 根据 Node.js 运行平台自动安装一个原生引擎，支持 macOS、Linux（glibc）与 Windows 的 x64 和 arm64。无需安装 Memora CLI。请保留可选依赖，若曾禁用可执行 `npm install --include=optional` 补装。

```sh
npm install @phodal/memora-sdk @phodal/memora-connectors
```

如果 npm 上还没有该版本，可以[从 GitHub Release 下载并离线安装](../sdk/README.md)。

## 1. 打开工作树，附上 PR，直接检索

在 Memora 仓库根目录执行以下调用。把 PR 链接换成自己仓库的链接即可。这个例子使用公开 PR，假设本地宿主允许读取当前工作树和该 PR。

```ts
import { WorkspaceContext } from "@phodal/memora-sdk"
import { githubPullRequest } from "@phodal/memora-connectors/github"

await using ctx = await WorkspaceContext.open({
  root: ".",
  sources: { pr: githubPullRequest("https://github.com/phodal/memora/pull/165") },
})

const task = await ctx.assemble("为什么要在 LIMIT 32 前去重？本地实现和测试在哪里？")
console.log(task.evidence)
```

`local` 代表当前工作树，`pr` 是给这条 PR 取的名字。`task.evidence` 包含选中的证据和出处，`task.snapshot` 标明实际版本，`task.coverage` 说明哪些依据缺失或被省略。需要纯本地检索时，去掉 `sources` 即可。

### 在同一个上下文里继续查

```ts
const hits = await ctx.search("named_dependency")
const comments = await ctx.search({ query: "32-row cap", sources: ["pr"] })

const hit = comments.hits.find(item => item.handle)
if (hit?.handle) console.log((await ctx.read({ handle: hit.handle })).text)
```

`search` 返回候选片段。`assemble` 根据问题选取代码、测试和评审证据，共用一次预算。两者可独立调用。传字符串等价于只给 `query`，需要控制范围、版本或预算时才传选项对象。

### 打开时会发生什么

- **一次打开，准备两种来源。** GitHub.com PR 必须对应本地工作树的某个 Git remote。默认同步 PR 描述、评审、行评论、普通讨论，外加前 100 个变更文件可用的补丁线索。私有仓库可用 `githubPullRequest({ token, owner, repo, number })`，通过宿主的密钥管理提供令牌。
- **刷新与权限。** `await ctx.sync("pr")` 刷新单个外部源，`await ctx.sync()` 按顺序刷新所有源。刷新、读取与查询串行执行。一个源失败时该源失效，已完成的其他源保留。使用 token 的 GitHub 连接器在查询和回读前重新检查权限。匿名连接器默认沿用会话快照，可设置 `live: true` 启用远程检查。已交付给调用方的副本无法撤回。
- **同步失败会显式报错。** 这里的两种来源都必需。PR 不可访问或同步失败时，`open` 报出来源和原因，不会悄悄只查本地。
- **本地单用户。** 代码索引按仓独立，随会话关闭释放。显式传入受信任的私有 `cacheDir` 后，同时提供 `cacheKey`、`authorize` 和 `sync` 的连接器才会持久化记录与游标。缓存为明文，必须放在每一个 Git 工作树之外。只有明确撤权（401、403、404）才会清除该源的磁盘快照和句柄。关闭上下文不会删除磁盘快照，登出时宿主应清理对应用户的缓存目录。
- **用完自动关闭。** `await using` 在离开作用域时释放会话。也可以使用普通 `const`，在 `finally` 里调用 `await ctx.close()`。需要回读原文时，请在会话关闭前使用句柄。

### Docker 服务如何判断可以接查询

以下接口属于 [#200](https://github.com/phodal/memora/issues/200) 的源码版本。使用同一提交构建的 [SDK 和原生包](../sdk/README.md#develop-locally)。npm 0.1.1 尚未提供这些接口。

```ts
import { WorkspaceContext } from "@phodal/memora-sdk"

const ctx = await WorkspaceContext.open({
  root: "/src",
  index: { directory: "/cache/memora", scope: "team-a" },
})

// 只在服务启动或需要刷新时调用。宿主在关闭服务时 await ctx.close()。
const warming = ctx.prepare({ until: "LEXICAL_READY", signal: AbortSignal.timeout(120_000) })

// 由就绪探针调用。探针不触发建库。
async function readyForTraffic() {
  const { search } = (await ctx.status()).sources.local
  return search.state === "ready" && search.lexical && search.graph
}

const prepared = await warming
if (prepared.generation) {
  await ctx.search({ query: "AppChatScope", expectedVersion: { local: { generation: prepared.generation } } })
}
```

- `status().ready` 延续会话可响应的含义。新会话从 `not_ready` 开始，复用已有缓存时也要先验证。提交并复核工作树后进入 `ready`。空仓库的 `coverage.files` 为 0。没有已验证版本时 `coverage` 为 null。
- `refreshing`、`scanned` 和 `total` 描述本次扫描，`coverage` 统计最近一次成功刷新的文件，包括清单。扫描结束后还要构图、提交和复核。首查自动刷新，省略 `prepare` 仍可使用。建库中的查询与原生写入串行执行，状态和取消走独立的控制路径。
- 已提交版本的 HEAD 发生变化或刷新失败会进入 `stale`，保留上次统计并给出 `reason`。探针只读取 Git HEAD 与内存状态，无法主动发现同 HEAD 的编辑。每次刷新和本地查询会重新枚举 Git 可见范围。严格版本可绑定 `generation`，索引中的路径或内容变化会返回 `STALE_VERSION`。
- 同一会话并发调用 `prepare` 共享工作。中止一个等待者只结束该调用，最后一个等待者退出才请求原生端在下一个检查点停止。已提交的数据可复用，未提交的事务在重试时重新执行。关闭后旧句柄失效。
- 默认使用内存。持久目录必须位于工作树外，使用宿主独占、支持文件锁的本地可写卷，按源码的敏感程度保护和清理。命名空间包含 Git 仓库、工作树路径、解析版本和宿主指定的访问域，默认域为 `local`。并发占用同一缓存会返回 `INDEX_IN_USE`。域只隔离缓存，授权仍由宿主执行。撤权时关闭会话并按策略清理卷。
- 当前 SDK 只预热本地代码的词法和结构索引，`queryEncoder` 为 `disabled`，`pendingBodies` 为 0。PR 快照留在内存。查看[容器实测和复现步骤](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/sdk-readiness.md)。

## 2. 怎么判断联合检索答对了

默认查当前工作树。若要核对合并版本，在同一个 `ctx` 上加一项本地版本条件即可。

```ts
const review = await ctx.assemble({
  query: "PR #165 的 32 条候选上限问题是怎样修复的？哪条回归测试覆盖它？",
  intent: "why",
  symbols: ["Plan::named_dependency"],
  expectedVersion: { local: { head: "0381206cfa46227bd9f59cab57d14ed5f7a71e1b" } },
  budgetTokens: 4096,
})
console.log(review.snapshot, review.coverage, review.evidence)
```

`expectedVersion` 是校验条件。它不会切换 Git 分支，也不会自动加载历史文件。评论对应的原始提交为 `0c292d8`，PR 最终头提交为 `f0a33a1`，合并提交为 `0381206`。如果工作树 HEAD 与上面指定的合并提交不同，严格查询将返回 `STALE_VERSION`。即使 HEAD 匹配，也应查看命中文件是否有未提交修改。

在包含该改动的工作树上，可用 [live.mjs](../sdk/test/live.mjs) 验证以下三种证据。`matched_change` 表示补丁中的代码块能在当前可见源码中唯一匹配。`test_change` 表示 PR 中的测试改动，来源仍是 GitHub。

| 想知道什么 | 期望的证据来源 | 能够支持的判断 |
|---|---|---|
| 为什么修改 | `pr` 的[行评论](https://github.com/phodal/memora/pull/165#discussion_r4997087310)，可沿原始锚点核对[旧版 390–406 行](https://github.com/phodal/memora/blob/0c292d89a30fa45a2b564a45a876deb483297ca4/crates/code/src/navigation/compact/repair.rs#L390-L406) | 旧实现先截取 32 条调用，再按类型筛选。无关调用可能挤掉 Issue 点名的真实依赖 |
| 现在怎样处理 | `local` 的[合并版 386–406 行](https://github.com/phodal/memora/blob/0381206cfa46227bd9f59cab57d14ed5f7a71e1b/crates/code/src/navigation/compact/repair.rs#L386-L406) | 查询先限定候选类型，按目标符号选取一次出现，再应用 32 条上限 |
| 测试断言在哪里 | `pr` 的 `test_change`，对照[回归测试 617–655 行](https://github.com/phodal/memora/blob/0381206cfa46227bd9f59cab57d14ed5f7a71e1b/crates/code/tests/navigation.rs#L617-L655) | 构造 36 次重复日志调用，验证解析出的日志调用超过 32 次，并断言检索内容仍包含目标方法和余额判断 |

只有评审意见时，结论止于“有人提出了这个问题”。只有测试源码时，可以说明断言验证什么。要声称某个提交的测试实际通过，还需要对应运行记录。若预算未装入关键断言，应报告缺口，或用 `sources: ["local"]` 和测试名继续查找。

## 多仓检索与增量连接器

```ts
await using ctx = await WorkspaceContext.open({
  root: "/work/service",
  repositories: { web: "/work/web" },
  sources: { pr: githubPullRequest({ owner, repo, number, token }) },
  cacheDir: "/private/user/memora-cache",
})
await ctx.sync("pr")
const task = await ctx.assemble({
  query: "retry_payment", sources: ["local", "web", "pr"], budgetTokens: 4096,
})
```

`repositories` 最多添加 15 个仓库，与外部源共用别名空间。结果按来源身份和路径去重。每个 Git 根可以通过 `expectedVersion` 指定 HEAD，外部源校验 generation。PR 补丁提示只用于主仓。只读 `ctx.reader` 无权同步。

自定义来源可在首次 `load` 返回字符串 `cursor`。后续 `sync(signal, previous)` 可返回完整快照，或用 `deleted` 列出删除 ID 并在 `records` 提供新增与更新。补丁提示 `additions` 每次整体替换。内容变化后旧句柄失效。缓存键须区分账号、权限范围及过滤条件。重新打开会先授权，再使用已保存的游标同步。GitHub 使用逐页 ETag 复用未变的评论和评审，每次刷新仍读取 PR 元数据及补丁。

## 3. 后续接口草案（0.1.1 未提供）

以下方案保留用于讨论持久索引与写入管理。当前版本自定义来源只需提供 `ContextSource.load(signal)`，返回 `sourceId` 与 `records`，由 `WorkspaceContext.open` 统一管理。

<details>
<summary>在宿主中手动同步 PR 和组合查询范围</summary>

假设宿主已经提供四个输入。`github` 是已获授权的 GitHub 客户端，`database` 是本地存储位置，`policy` 绑定调用身份和允许访问的范围，`workspaceRoot` 指向同一仓库的本地 Git 工作树。示例中的 `./host.js` 代表应用自己的配置模块。宿主负责核实工作树仓库身份与 PR 所属仓库一致。凭证只交给 GitHub 适配器。

```ts
import { ContextClient } from "@phodal/memora-sdk"
import { SyncRunner, type SourceAdapter } from "@phodal/memora-connectors"
import { githubPullRequest } from "@phodal/memora-connectors/github"
import { database, github, policy, workspaceRoot } from "./host.js"

const client = await ContextClient.open({ database, policy })

try {
  // ① 准备一个来源。PR 描述默认包含在内。
  const adapter: SourceAdapter = githubPullRequest({
    github,
    owner: "phodal",
    repo: "memora",
    number: 165,
    include: ["reviews", "reviewComments", "issueComments"],
  })

  // ② 第一次创建独立索引，后续同步使用 mode: "open"。
  const { binding } = await adapter.describe()
  const pr = await client.openDirect({
    name: "memora-pr-165",
    binding,
    mode: "create",
    access: "readWrite",
  })
  const report = await new SyncRunner().sync({
    adapter,
    writer: pr.writer,
    mode: "auto",
  })
  if (report.status !== "published") {
    throw new Error("本轮 PR 同步未确认发布", { cause: report })
  }

  // ③ 查询端只需要 reader。两个来源都设为必需。
  const workspace = await client.openWorkspace({ root: workspaceRoot })
  const reader = client.compose({ local: workspace.reader, pr: pr.reader })

  // ④ 一次组装，共享同一份预算。要求刚才发布的版本仍然有效。
  const task = await reader.assemble({
    query: "为什么要在 LIMIT 32 前过滤类型并去重？本地实现和回归测试在哪里？",
    intent: "why",
    symbols: ["Plan::named_dependency"],
    budgetTokens: 4096,
    expectedVersion: { pr: { generation: report.receipt.generation } },
  })

  console.log(task.snapshot, task.coverage, task.budget)
  for (const item of task.evidence) {
    console.log(item.sourceAlias, item.kind, item.ref, item.excerpt)
  }

  // ⑤ 选择一条已返回的评论。这里用真实评论 ID 模拟用户点击。
  const comment = task.evidence.find(
    item => item.sourceAlias === "pr" && item.ref.recordId === "review-comment/4997087310",
  )
  if (comment?.handle) {
    const page = await reader.read({ handle: comment.handle, maxBytes: 2048 })
    console.log(page.ref, page.text, page.nextOffset)
  }
} finally {
  await client.close()
}
```

`mode: "create"` 只用于首次创建，索引重名时不覆盖。`mode: "open"` 校验既有绑定。`access: "readWrite"` 表示宿主申请两种权限，供本例在同一进程里同步和查询。`compose` 的键是本次查询的来源别名，`item.ref.sourceId` 才是持久身份。`page.nextOffset` 存在时，用同一句柄把它传给下一次 `read` 的 `offset`。

如果这次组装没有返回指定的评论，这段代码不会自行抓取 GitHub。可用 `reader.search` 搜索更多候选。`report.receipt.generation` 是本次发布成功的索引代次，与 Git 提交号及 PR 编号相互独立。

</details>

<details>
<summary>后台负责同步，前台只读已发布的索引</summary>

后台已完成同步时，前台可以直接重开只读索引。宿主保存的是来源绑定，授权仍按当前调用者校验。下面是另一段独立的使用示例，不需要导入 Connector 库或提供 GitHub 客户端。

```ts
import { ContextClient } from "@phodal/memora-sdk"
import { database, policy, prBinding, workspaceRoot } from "./host.js"

const client = await ContextClient.open({ database, policy })
try {
  const local = await client.openWorkspace({ root: workspaceRoot })
  const pr = await client.openDirect({
    name: "memora-pr-165", binding: prBinding, mode: "open", access: "read",
  })
  const reader = client.compose({ local: local.reader, pr: pr.reader })
  console.log(await reader.status())

  const result = await reader.search({
    query: "32-row cap",
    sources: ["pr"],
    kinds: ["review_comment"],
    limit: 3,
  })
  console.log(result.hits)

  const task = await reader.assemble({
    query: "本地代码怎样避免重复调用挤掉 Issue 点名的依赖？",
    intent: "what",
    budgetTokens: 4096,
  })
  console.log(task.snapshot, task.evidence, task.coverage)
} finally {
  await client.close()
}
```

`search` 适合先找某条评论，过滤只对这次搜索有效。`assemble` 独立检索两个来源，不需要把搜索结果手工拼进提示词。若应用只接收宿主传入的联合 reader，连打开索引的步骤也可省去。

</details>

<details>
<summary>自己提供 GitHub PR Connector</summary>

`githubPullRequest` 是建议提供的预设。若要接入公司内部的 GitHub 网关，可替换手动同步示例中的 `adapter`。下例声明两个由网关提供的操作，省略函数体。

```ts
import type { SourceAdapter } from "@phodal/memora-connectors"

declare const describePR: SourceAdapter["describe"]
declare const fetchPRPage: SourceAdapter["fetchPage"]

const adapter = {
  describe: describePR,
  fetchPage: fetchPRPage,
} satisfies SourceAdapter
```

### describe 要告诉 SDK 什么

一个来源只负责一条 PR。下面是 `await adapter.describe()` 的示例结果。GitHub 实例、仓库 ID 和 PR ID 确定身份，PR 编号方便发起请求。`binding` 只描述来源，宿主另行校验访问权。

```ts
const description = {
  binding: {
    sourceId: "github:github.com:repo:1500192667:pr:5945263256",
    scope: {
      repositoryId: "1500192667",
      pullNumber: 165,
      include: ["pull_request", "review", "review_comment", "issue_comment"],
    },
    mappingVersion: 1,
  },
  capabilities: { full: true, delta: false },
} satisfies Awaited<ReturnType<SourceAdapter["describe"]>>
```

首版只做单 PR 全量同步。`auto` 因而选择 `replace`，覆盖范围只有 PR #165。将来若一个索引容纳整仓 PR，刷新其中一条就要走对象级增量，不能用这条 PR 的数据替换整仓索引。

### fetchPage 如何把 GitHub 变成记录

`SyncRunner` 传入同步模式 `mode`、已发布进度 `progress`、本轮续页令牌 `pageToken` 和取消信号 `signal`。首轮不带进度或令牌。适配器按下表顺序读取四组资源，保留各自独立的身份。下表路径均相对于 `/repos/phodal/memora`。

| GitHub 资源 | 建议的记录类型和 ID | 保留的关系 |
|---|---|---|
| [PR 详情](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request) `/pulls/165` | `pull_request` · `pull/5945263256` | 标题、描述、base、head、合并提交和原始链接 |
| [评审提交](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request) `/pulls/165/reviews` | `review` · `review/6434986083` | 所属 PR、评审状态、正文和评审对应提交 |
| [行评论](https://docs.github.com/en/rest/pulls/comments#list-review-comments-on-a-pull-request) `/pulls/165/comments` | `review_comment` · `review-comment/4997087310` | 所属 Review、原始提交、文件、行号、侧别和回复关系 |
| [普通讨论](https://docs.github.com/en/rest/issues/comments#list-issue-comments) `/issues/165/comments` | `issue_comment` · `issue-comment/7901811486` | 所属 PR 与原文链接，无文件位置时不构造行号 |

下面展示 `fetchPage` 返回的一页数据。为便于阅读只列出一条[真实行评论](https://github.com/phodal/memora/pull/165#discussion_r4997087310)，`text` 仅展示标题，实际入库保留原文。`next` 中的令牌代表本轮接下来要读取的资源。

```ts
const page = {
  pageId: "review-comments/1",
  changes: [{
    op: "upsert",
    record: {
      recordId: "review-comment/4997087310",
      kind: "review_comment",
      text: "Apply the named-type filter before the 32-row cap.",
      url: "https://github.com/phodal/memora/pull/165#discussion_r4997087310",
      metadata: {
        reviewId: "review/6434986083",
        updatedAt: "2026-12-21T04:52:44Z",
        path: "crates/code/src/navigation/compact/repair.rs",
        originalCommit: "0c292d89a30fa45a2b564a45a876deb483297ca4",
        originalLine: 390,
        side: "RIGHT",
        line: null,
      },
    },
  }],
  next: { kind: "more", pageToken: "issue-comments/1" },
} satisfies Awaited<ReturnType<SourceAdapter["fetchPage"]>>
```

- **正文和代码位置各有版本。** 评论修订由内容与元数据确定。[GitHub 记录](https://api.github.com/repos/phodal/memora/pulls/comments/4997087310)的 `original_commit_id` 和 `original_line` 映射成历史锚点，`line` 为空时保留空值。`reader.read` 读取评论原文，查看代码则使用工作树证据自己的句柄。
- **分页和完成分开。** 每组列表按 GitHub 的 [Link 分页](https://docs.github.com/en/rest/using-the-rest-api/using-pagination-in-the-rest-api)跟随下一页。组内没有下一页时，继续下一组。四组均完成，并核对本轮对象范围与变化后，末页才返回 `complete` 和完整性确认。分页令牌不充当下次同步的增量游标。
- **中途失败保留上一版。** 限流、漏页或无法证明枚举完整时放弃本轮替换。权限失效时还要停止交付旧数据。若 `report.status` 为 `unknown`，先用 `pr.writer.receipt` 核对该批次，再决定是否重试。

</details>
