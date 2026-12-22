import { resolve } from "node:path"
import { realpath } from "node:fs/promises"
import { ContextError, Engine, type LocalResult, verifyRepository } from "./native.js"
import {
  assemble,
  bounded,
  type Candidate,
  type ContextSource,
  digest,
  type Evidence,
  external,
  local,
  match,
  type Query,
  rank,
  type Snapshot,
  type TaskQuery,
  terms,
} from "./retrieval.js"

export { ContextError } from "./native.js"
export type {
  ContextSource,
  Evidence,
  Query,
  Snapshot,
  SourceRecord,
  TaskQuery,
} from "./retrieval.js"

type Loaded = Awaited<ReturnType<ContextSource["load"]>> & { generation: string }
type SearchQuery = Query & { limit?: number }
export interface LocalSearchStatus {
  state: "not_ready" | "ready" | "stale"
  refreshing: boolean
  generation: string | null
  lexical: boolean
  graph: boolean
  queryEncoder: "disabled"
  pendingBodies: 0
  scanned: number
  total: number
  reason: "head_changed" | "refresh_failed" | "cancelled" | null
  coverage: {
    files: number
    skipped: number
    parsed: number
    updated: number
    reused: number
    removed: number
  } | null
}
interface Preparation {
  controller: AbortController
  work: Promise<LocalSearchStatus>
  waiters: number
}
export interface WorkspaceOptions {
  index?: { directory: string; scope?: string }
  root: string
  sources?: Record<string, ContextSource>
  signal?: AbortSignal
}
export interface ReadRequest {
  handle: string
  offset?: number
  maxBytes?: number
}
export type ContextReader = Pick<WorkspaceContext, "search" | "assemble" | "status" | "read">
type Saved = Pick<Candidate, "locator"> & { ref: Evidence["ref"] }

function fail(message: string): never {
  throw new ContextError("INVALID_ARGUMENT", message)
}

function normalize<T extends Query>(input: string | T): T {
  const opt = typeof input === "string" ? { query: input } as T : structuredClone(input)
  if (typeof opt?.query !== "string" || !opt.query.trim() || Buffer.byteLength(opt.query) > 4096) {
    fail("Invalid query")
  }
  for (const key of ["files", "symbols", "kinds", "sources"] as const) {
    const values = opt[key]
    if (
      values !== undefined && (!Array.isArray(values) || !values.length || values.length > 64 ||
        values.some((v) => typeof v !== "string" || !v.trim() || v.length > 1024))
    ) fail("Invalid " + key)
  }
  return opt
}

export class WorkspaceContext {
  readonly #engine: Engine
  readonly #sources = new Map<string, Loaded>()
  readonly #handles = new Map<string, Saved>()
  readonly #localId: string
  #closed = false
  #preparing?: Preparation
  #queue: Promise<unknown> = Promise.resolve()
  readonly reader: ContextReader

  private constructor(root: string, index?: WorkspaceOptions["index"]) {
    this.#localId = "worktree:" + digest(root)
    if (
      index && (typeof index.directory !== "string" || !index.directory.trim() ||
        (index.scope !== undefined && (typeof index.scope !== "string" || !index.scope.trim())))
    ) {
      fail("Invalid index directory or scope")
    }
    this.#engine = new Engine(
      root,
      index && {
        directory: resolve(index.directory),
        scope: digest(index.scope ?? "local"),
      },
    )
    this.reader = Object.freeze({
      search: this.search.bind(this),
      assemble: this.assemble.bind(this),
      status: this.status.bind(this),
      read: this.read.bind(this),
    })
  }

  static async open(
    { root, index, sources = {}, signal = AbortSignal.timeout(120000) }: WorkspaceOptions,
  ) {
    signal.throwIfAborted()
    const path = await realpath(root)
    const ctx = new WorkspaceContext(path, index)
    try {
      await ctx.status()
      const ids = new Set<string>()
      for (const [alias, source] of Object.entries(sources)) {
        if (
          !/^[a-zA-Z][\w-]{0,63}$/.test(alias) || alias === "local" || alias in Object.prototype
        ) {
          fail("Invalid or reserved alias: " + alias)
        }
        signal.throwIfAborted()
        try {
          if (source.repository) await verifyRepository(path, source.repository)
          const data = structuredClone(await source.load(signal))
          signal.throwIfAborted()
          if (!data.sourceId || ids.has(data.sourceId) || data.sourceId === ctx.#localId) {
            fail("Invalid or duplicate source")
          }
          ids.add(data.sourceId)
          if (new Set(data.records.map((r) => r.recordId)).size !== data.records.length) {
            fail("Duplicate record")
          }
          ctx.#sources.set(alias, { ...data, generation: digest(JSON.stringify(data)) })
        } catch (error) {
          const code = error instanceof ContextError ? error.code : "SOURCE_UNAVAILABLE"
          throw new ContextError(
            code,
            alias + ": " + (error instanceof Error ? error.message : "Sync failed"),
            alias,
          )
        }
      }
      return ctx
    } catch (error) {
      await ctx.close()
      throw error
    }
  }

  #active() {
    if (this.#closed) throw new ContextError("CLOSED", "Workspace closed")
  }

  async #snapshot(selected: string[]): Promise<Snapshot> {
    this.#active()
    const snapshot: Snapshot = {}
    for (const name of selected) {
      if (name === "local") {
        const { head } = await this.#engine.request<{ head: string | null }>("status")
        snapshot.local = { sourceId: this.#localId, head }
      } else {
        const scope = this.#sources.get(name)
        if (!scope) fail("Unknown source: " + name)
        snapshot[name] = { sourceId: scope.sourceId, generation: scope.generation }
      }
    }
    return snapshot
  }

  async status() {
    this.#active()
    const local = await this.#engine.request<{
      head: string | null
      search: LocalSearchStatus
      protocol?: number
    }>("status")
    if (local.protocol !== 1) {
      throw new ContextError(
        "ENGINE_VERSION",
        "The SDK and native Memora package must match version. This SDK requires protocol 1 with id-correlated responses.",
      )
    }
    const snapshot: Snapshot = {
      local: { sourceId: this.#localId, head: local.head },
      ...await this.#snapshot([...this.#sources.keys()]),
    }
    return { snapshot, ready: true, sources: { local: { search: local.search } } }
  }

  // The host owns warmup. Dropping one caller must not cancel another caller's work.
  async prepare(
    { until = "LEXICAL_READY", signal }: { until?: "LEXICAL_READY"; signal?: AbortSignal } = {},
  ): Promise<LocalSearchStatus> {
    this.#active()
    if (until !== "LEXICAL_READY") fail("Unsupported search capability")
    signal?.throwIfAborted()
    if (!this.#preparing) {
      const controller = new AbortController()
      const work = this.#engine.request<LocalSearchStatus>("prepare", {}, controller.signal)
      this.#preparing = {
        controller,
        waiters: 0,
        work: work.finally(() => {
          if (this.#preparing?.controller === controller) this.#preparing = undefined
        }),
      }
    }
    const group = this.#preparing
    group.waiters++
    let cancel: (() => void) | undefined
    try {
      if (!signal) return await group.work
      return await new Promise<LocalSearchStatus>((resolve, reject) => {
        cancel = () => reject(signal.reason)
        signal.addEventListener("abort", cancel, { once: true })
        group.work.then(resolve, reject)
      })
    } finally {
      if (cancel) signal?.removeEventListener("abort", cancel)
      if (--group.waiters === 0 && group === this.#preparing) {
        this.#preparing = undefined
        group.controller.abort()
      }
    }
  }

  // Keep handle issuance and final budget selection ordered across async clients.
  #serial<T>(fn: () => Promise<T>): Promise<T> {
    const task = this.#queue.then(fn)
    this.#queue = task.catch(() => {})
    return task
  }

  async #retrieve(query: TaskQuery, intent?: string) {
    const selected = query.sources ?? ["local", ...this.#sources.keys()]
    const snapshot = await this.#snapshot(selected)
    for (const [name, expected] of Object.entries(query.expectedVersion ?? {})) {
      if (!Object.hasOwn(snapshot, name)) fail("Version outside query scope")
      const version = snapshot[name]
      if (
        name === "local"
          ? ("head" in expected ? version.head !== expected.head : !("generation" in expected))
          : !("generation" in expected && version.generation === expected.generation)
      ) {
        throw new ContextError("STALE_VERSION", "Version mismatch: " + name, name)
      }
    }
    const pool: Candidate[] = []
    const keys = terms([query.query, ...query.symbols ?? [], ...query.files ?? []].join(" "))
    const hints: [string, string][] = []
    for (const [name, source] of this.#sources) {
      if (!selected.includes(name)) continue
      for (const record of source.records) {
        if (query.kinds && !query.kinds.includes(record.kind)) continue
        const candidate = external(name, source.sourceId, record, keys)
        if (
          candidate.score > 0 || (intent && record.kind === "pull_request" &&
            (/\b(pr|pull request)\b|评审|这次修改|变更/i.test(query.query) || keys.length === 0))
        ) pool.push(candidate)
      }
      for (const hint of source.additions ?? []) hints.push(hint)
    }
    let limited = false
    if (snapshot.local) {
      const additions = hints.map((pair) => ({ pair, score: match(pair[1], keys) }))
        .sort((a, b) => b.score - a.score).slice(0, 32).map((c) => c.pair)
      const text = [query.query, ...query.symbols ?? [], ...query.files ?? []].join(" ")
      const result = await this.#engine.request<LocalResult>("query", { query: text, additions })
      if (result.head !== snapshot.local.head) {
        throw new ContextError("STALE_VERSION", "HEAD changed")
      }
      // Compare the actual verified inputs, including same-HEAD working-tree edits.
      const expected = query.expectedVersion?.local
      if (expected && "generation" in expected && expected.generation !== result.generation) {
        throw new ContextError("STALE_VERSION", "Index generation changed", "local")
      }
      snapshot.local.generation = result.generation
      limited = result.limited || hints.length > additions.length
      pool.push(...local(this.#localId, result, keys, new Set(query.files ?? [])))
    }
    return { snapshot, candidates: rank(pool, query, intent), limited }
  }

  #issue(candidates: Candidate[], count: number) {
    this.#active()
    for (const { item, locator } of candidates.slice(0, count)) {
      this.#handles.set(item.handle, { ref: structuredClone(item.ref), locator })
    }
    while (this.#handles.size > 256) this.#handles.delete(this.#handles.keys().next().value!)
  }

  async search(input: string | SearchQuery) {
    const query = normalize(input)
    const limit = bounded(query.limit ?? 10, 1, 100)
    return this.#serial(async () => {
      const { snapshot, candidates, limited } = await this.#retrieve(query)
      const hits = candidates.slice(0, limit).map((c) => c.item)
      this.#issue(candidates, hits.length)
      return {
        schemaVersion: 1,
        untrusted: true,
        snapshot,
        hits,
        coverage: { limited, omitted: candidates.length - hits.length },
      }
    })
  }

  async assemble(input: string | TaskQuery) {
    const query = normalize(input)
    let intent = query.intent ?? "auto"
    if (!["auto", "what", "why", "should"].includes(intent)) fail("Invalid intent")
    if (intent === "auto") {
      intent = /为什么|为何|\bwhy\b/i.test(query.query)
        ? "why"
        : /应该|规范|\bshould\b/i.test(query.query)
        ? "should"
        : "what"
    }
    return this.#serial(async () => {
      const { snapshot, candidates, limited } = await this.#retrieve(query, intent)
      const task = await assemble(this.#engine, candidates, query, intent, snapshot, limited)
      this.#issue(candidates, task.evidence.length)
      return task
    })
  }

  async read({ handle, offset = 0, maxBytes = 8192 }: ReadRequest) {
    this.#active()
    bounded(maxBytes, 4, 65536)
    bounded(offset, 0, Number.MAX_SAFE_INTEGER)
    const saved = this.#handles.get(handle)
    if (!saved) throw new ContextError("HANDLE_EXPIRED", "Unknown or expired handle")
    const ref = structuredClone(saved.ref)
    if ("native" in saved.locator) {
      const slice = await this.#engine.request<{ text: string; next_offset: number | null }>(
        "read",
        {
          handle: saved.locator.native,
          offset,
          bytes: maxBytes,
        },
      )
      return { ref, text: slice.text, nextOffset: slice.next_offset ?? undefined }
    }
    const data = Buffer.from(saved.locator.text)
    if (offset > data.length || (data[offset] & 192) === 128) fail("Invalid UTF-8 offset")
    let end = Math.min(offset + maxBytes, data.length)
    while (end < data.length && (data[end] & 192) === 128) end--
    return {
      ref,
      text: data.toString("utf8", offset, end),
      nextOffset: end < data.length ? end : undefined,
    }
  }

  async close() {
    this.#closed = true
    this.#preparing?.controller.abort()
    this.#handles.clear()
    this.#sources.clear()
    await this.#engine.close()
  }
  [Symbol.asyncDispose]() {
    return this.close()
  }
}
