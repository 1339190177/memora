import assert from "node:assert/strict"
import { WorkspaceContext } from "@phodal/memora-sdk"
import { githubPullRequest } from "@phodal/memora-connectors/github"

await using ctx = await WorkspaceContext.open({
  root: process.argv[2] ?? "..",
  sources: { pr: githubPullRequest("https://github.com/phodal/memora/pull/165") },
})

const task = await ctx.assemble("为什么要在 LIMIT 32 前去重？本地实现和测试在哪里？")
console.log(task.snapshot, task.budget, task.coverage)
for (const e of task.evidence) {
  console.log(e.kind, e.ref.recordId, e.ref.anchor, e.via, e.excerpt.slice(0, 50))
}
const comments = await ctx.search({
  query: "32-row cap",
  sources: ["pr"],
  kinds: ["review_comment"],
})
console.log(comments.hits.map((c) => c.ref.recordId))
const comment = comments.hits.find((e) => e.url.endsWith("#discussion_r4997087310"))
assert.ok(comment)
assert.match((await ctx.read(comment)).text, /32-row cap/)
assert.ok(task.evidence.some((e) => e.sourceAlias === "pr"))
const english = await ctx.assemble("Why filter before LIMIT 32? Find the implementation and tests.")
for (const result of [task, english]) {
  const implementation = result.evidence.find((e) => e.sourceAlias === "local")
  assert.equal(implementation.via, "matched_change")
  assert.equal(implementation.ref.recordId, "crates/code/src/navigation/compact/repair.rs")
  assert.match(implementation.excerpt, /LIMIT 32/)
  assert.match((await ctx.read(implementation)).text, /LIMIT 32/)
  assert.ok(
    result.evidence.some((e) => e.kind === "test_change" && e.excerpt.includes("authorize_charge")),
  )
}
const testChange = task.evidence.find((e) =>
  e.kind === "test_change" && e.metadata.path === "crates/code/tests/navigation.rs"
)
assert.ok(testChange)
const testText = (await ctx.read({ ...testChange, maxBytes: 65536 })).text
assert.match(testText, /repeat\(36\)/)
assert.match(testText, /text.contains\("authorize_charge"\)/)
for (const item of task.evidence) {
  const page = await ctx.read({ handle: item.handle, maxBytes: 65536 })
  assert.deepEqual(page.ref, item.ref)
}
