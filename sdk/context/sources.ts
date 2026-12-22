import { randomUUID } from "node:crypto"
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { ContextError, verifyRepository } from "./native.js"
import { type ContextSource, digest, type SourceSnapshot } from "./retrieval.js"

export type Loaded = SourceSnapshot & { generation: string }

// Persist only validated records, change hints and the connector's opaque cursor.
// No clients, credentials or handles are serialized.
export class SourceState {
  data?: Loaded
  readonly #file?: string
  constructor(
    readonly alias: string,
    readonly source: ContextSource,
    readonly root: string,
    readonly directory?: string,
  ) {
    if (directory && source.cacheKey && source.authorize && source.sync) {
      const id = digest(JSON.stringify([root, alias, source.repository, source.cacheKey]))
      this.#file = join(directory, id + ".json")
    }
  }

  async invalidate() {
    this.data = undefined
    if (this.#file) await rm(this.#file, { force: true })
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
    if (!previous && this.#file) {
      try {
        const stored: Loaded & { integrity: string } = JSON.parse(await readFile(this.#file, "utf8"))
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
    if (this.#file && this.directory) {
      await mkdir(this.directory, { recursive: true, mode: 0o700 })
      const temp = this.#file + "." + randomUUID()
      try {
        const integrity = digest(JSON.stringify([loaded.generation, loaded.cursor]))
        await writeFile(temp, JSON.stringify({ ...loaded, integrity }), { flag: "wx", mode: 0o600, signal })
        await rename(temp, this.#file)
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
