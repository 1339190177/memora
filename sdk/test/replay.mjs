// Compare two SDK builds at the same canonical root, one JSON line per case.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { WorkspaceContext } from "@phodal/memora-sdk"

const [root, cases, directory] = process.argv.slice(2)
assert.ok(cases, "usage: node replay.mjs ROOT pero.tsv [CACHE]")
const rows = readFileSync(cases, "utf8").trimEnd().split(/\r?\n/).slice(1)
const ctx = await WorkspaceContext.open({ root, ...(directory && { index: { directory } }) })
try {
  if (directory) await ctx.prepare()
  await ctx.search("AppChatScope")
  for (const [i, row] of rows.entries()) {
    const [expected, , query] = row.split("\t")
    const start = performance.now()
    const result = await ctx.search({ query, limit: 12 })
    const elapsed = performance.now() - start
    const paths = [...new Set(result.hits.map((hit) => hit.ref.recordId))]
    const rank = paths.indexOf(expected) + 1
    // Session handles are random. Older SDKs have no local index generation.
    delete result.snapshot.local.generation
    for (const hit of result.hits) delete hit.handle
    const digest = createHash("sha256").update(JSON.stringify(result)).digest("hex")
    console.log(JSON.stringify({ id: i + 1, rank, digest, elapsed }))
  }
} finally {
  await ctx.close()
}
