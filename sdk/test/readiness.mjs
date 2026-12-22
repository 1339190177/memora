// Run with a fresh cache on a writable volume, outside the read-only Git worktree.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { WorkspaceContext } from "@phodal/memora-sdk"

const [root, directory, query, expected] = process.argv.slice(2)
assert.ok(expected, "usage: node readiness.mjs ROOT CACHE QUERY EXPECTED_TOP_FILE")
const clock = () => performance.now()
const ms = (n) => Math.round(n * 10) / 10

async function measure(previous) {
  const start = clock()
  const ctx = await WorkspaceContext.open({ root, index: { directory } })
  try {
    const opened = clock()
    const status = async () => (await ctx.status()).sources.local.search
    assert.equal((await status()).state, "not_ready")
    let complete = false
    let observed = 0
    let maxPoll = 0
    const work = ctx.prepare().finally(() => {
      complete = true
    })
    const poll = async () => {
      while (!complete) {
        const t = clock()
        const progress = await status()
        maxPoll = Math.max(maxPoll, clock() - t)
        if (progress.refreshing && !complete) observed++
        if (!complete) await delay(100)
      }
    }
    const firstReady = async () => {
      const ready = await work
      const prepared = clock()
      assert.equal(ready.state, "ready")
      assert.equal(ready.queryEncoder, "disabled")
      if (previous) {
        assert.equal(ready.coverage.parsed, 0)
        assert.equal(ready.generation, previous)
      }
      const t = clock()
      const result = await ctx.search(query)
      const first = clock()
      assert.equal(result.hits[0]?.ref.recordId, expected)
      assert.equal(result.snapshot.local.generation, ready.generation)
      assert.equal((await status()).coverage.parsed, 0)
      return { ready, prepared, first, firstSearch: first - t }
    }
    const [{ ready, prepared, first, firstSearch }] = await Promise.all([firstReady(), poll()])
    if (prepared - opened > 1000) assert.ok(observed > 0, "status blocked during warmup")
    const samples = []
    for (let i = 0; i < 10; i++) {
      const t = clock()
      const result = await ctx.search(query)
      samples.push(clock() - t)
      assert.equal(result.hits[0]?.ref.recordId, expected)
    }
    // Nearest-rank P95 for ten serial warm queries.
    const p95 = Math.max(...samples)
    console.log(JSON.stringify({
      phase: previous ? "reopen" : "initial",
      openMs: ms(opened - start),
      readyMs: ms(prepared - start),
      processReadyMs: previous ? undefined : ms(prepared),
      processFirstCorrectMs: previous ? undefined : ms(first),
      firstSearchMs: ms(firstSearch),
      firstCorrectMs: ms(first - start),
      warmP95Ms: ms(p95),
      withinTarget: firstSearch <= 2 * p95,
      observedDuringRefresh: observed,
      maxStatusMs: ms(maxPoll),
      coverage: ready.coverage,
    }))
    return ready.generation
  } finally {
    await ctx.close()
  }
}

await measure(await measure())
