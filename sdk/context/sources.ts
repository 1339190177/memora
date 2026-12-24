import { randomUUID } from "node:crypto"
import { readdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { basename, join } from "node:path"
import {
  assertCacheOutsideWorktrees,
  ContextError,
  ensureCacheOutsideWorktrees,
  verifyRepository,
} from "./native.js"
import { type ContextSource, digest, type SourceSnapshot } from "./retrieval.js"

export type Loaded = SourceSnapshot & { generation: string }

const SNAPSHOT_DIGEST = /^[0-9a-f]{64}$/

// Persist only validated records, change hints and the connector's opaque cursor.
// No clients, credentials or handles are serialized.
export class SourceState {
  data?: Loaded
  readonly #name?: string
  readonly #prefix?: string
  readonly #legacy?: string
  readonly #roots: string[]
  constructor(
    readonly alias: string,
    readonly source: ContextSource,
    readonly root: string,
    readonly directory?: string,
    roots: string[] = [root],
  ) {
    this.#roots = roots
    if (directory && source.cacheKey && source.authorize && source.sync) {
      // Stable prefix per (root, alias, repository); the suffix varies with
      // cacheKey (which embeds the token), so token rotation can find and
      // remove the previous plaintext snapshot instead of orphaning it.
      this.#prefix = digest(JSON.stringify([root, alias, source.repository])) + "."
      this.#name = this.#prefix + digest(source.cacheKey) + ".json"
      // Pre-upgrade snapshots hashed the cache key into a single digest.
      this.#legacy =
        digest(JSON.stringify([root, alias, source.repository, source.cacheKey])) + ".json"
    }
  }

  async #cacheFile() {
    if (!this.#name || !this.directory) return
    await assertCacheOutsideWorktrees(this.directory, this.#roots)
    return join(this.directory, this.#name)
  }

  #completedSnapshot(entry: string) {
    if (this.#legacy && entry === this.#legacy) return true
    if (!this.#prefix || !entry.startsWith(this.#prefix) || !entry.endsWith(".json")) return false
    const key = entry.slice(this.#prefix.length, -".json".length)
    return SNAPSHOT_DIGEST.test(key)
  }

  async #listCache(directory: string) {
    try {
      return await readdir(directory)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [] as string[]
      throw error
    }
  }

  async #removeSiblings(directory: string) {
    if (!this.#prefix || !this.#name) return
    const entries = await this.#listCache(directory)
    await Promise.all(entries
      .filter((entry) => entry !== this.#name && this.#completedSnapshot(entry))
      .map((entry) => rm(join(directory, entry), { force: true })))
  }

  async #removeLegacy(directory: string) {
    if (!this.#legacy) return
    await rm(join(directory, this.#legacy), { force: true })
  }

  async invalidate() {
    this.data = undefined
    const file = await this.#cacheFile().catch(() => this.#name && this.directory
      ? join(this.directory, this.#name)
      : undefined)
    if (file) await rm(file, { force: true })
    if (this.directory) {
      await this.#removeLegacy(this.directory)
      await this.#removeSiblings(this.directory)
    }
  }

  async authorize(signal: AbortSignal) {
    signal.throwIfAborted()
    if (this.source.repository) await verifyRepository(this.root, this.source.repository)
    if (this.source.authorize && !await this.source.authorize(signal)) {
      throw new ContextError("ACCESS_DENIED", "Source access revoked", this.alias)
    }
    signal.throwIfAborted()
  }

  async refresh(signal: AbortSignal, ids: Set<string>) {
    await this.authorize(signal)
    let previous = this.data
    const existing = await this.#cacheFile()
    if (!previous && existing) {
      try {
        const stored: Loaded & { integrity: string } = JSON.parse(await readFile(existing, "utf8"))
        if (stored && generation(stored) === stored.generation &&
          stored.integrity === digest(JSON.stringify([stored.generation, stored.cursor]))) {
          previous = stored
        }
      } catch (error) {
        if (!(error instanceof SyntaxError) && (error as NodeJS.ErrnoException).code !== "ENOENT") {
          throw error
        }
      }
    }
    const result = structuredClone(previous && this.source.sync
      ? await this.source.sync(signal, structuredClone(previous))
      : await this.source.load(signal))
    signal.throwIfAborted()
    if (!result.sourceId || ids.has(result.sourceId) ||
      (previous && result.sourceId !== previous.sourceId)) {
      throw new ContextError("INVALID_ARGUMENT", "Invalid or duplicate source", this.alias)
    }
    const records = new Map(result.records.map((r) => [r.recordId, r]))
    if (records.size !== result.records.length || result.records.some((r) =>
      !r.recordId || !r.kind || typeof r.text !== "string"
    )) throw new ContextError("INVALID_ARGUMENT", "Invalid or duplicate record", this.alias)
    const data: SourceSnapshot = {
      sourceId: result.sourceId,
      cursor: result.cursor,
      records: result.records,
      additions: result.additions,
    }
    if ("deleted" in result) {
      if (!previous || !Array.isArray(result.deleted)) throw new Error("Invalid delta")
      const next = new Map(previous.records.map((r) => [r.recordId, r]))
      for (const id of result.deleted) {
        if (records.has(id)) throw new Error("Conflicting delta")
        next.delete(id)
      }
      for (const [id, record] of records) next.set(id, record)
      data.records = [...next.values()]
      // Only a complete replacement set of patch hints is safe after a deletion.
    }
    const loaded = { ...data, generation: generation(data) }
    if (this.#name && this.directory) {
      const directory = await ensureCacheOutsideWorktrees(this.directory, this.#roots)
      const file = join(directory, basename(this.#name))
      const temp = file + "." + randomUUID()
      try {
        const integrity = digest(JSON.stringify([loaded.generation, loaded.cursor]))
        await writeFile(temp, JSON.stringify({ ...loaded, integrity }), { flag: "wx", mode: 0o600, signal })
        await rename(temp, file)
        await this.#removeLegacy(directory)
        await this.#removeSiblings(directory)
      } finally {
        await rm(temp, { force: true })
      }
    }
    this.data = loaded
  }
}

function generation(data: SourceSnapshot) {
  return digest(JSON.stringify([data.sourceId, data.records, data.additions]))
}
