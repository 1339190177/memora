import { execFile, spawn } from "node:child_process"
import { createInterface } from "node:readline"
import { createRequire } from "node:module"
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path"
import { mkdir, realpath } from "node:fs/promises"
import { promisify } from "node:util"

export class ContextError extends Error {
  constructor(readonly code: string, message: string, readonly source?: string) {
    super(message)
    this.name = "ContextError"
  }
}

export async function verifyRepository(cwd: string, repository: string) {
  const env = { ...process.env }
  for (const key of ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"]) {
    delete env[key]
  }
  const { stdout } = await promisify(execFile)("git", [
    "config",
    "--local",
    "--get-regexp",
    "^remote\\..*\\.url$",
  ], { cwd, env, timeout: 10000 }).catch(() => ({ stdout: "" }))
  const matches = stdout.split(/\r?\n/).some((line) => {
    const remote = line.split(/\s+/)[1] ?? ""
    const parts =
      /^(?:git@github\.com:|(?:ssh:\/\/git@|https:\/\/(?:[^/]*@)?)github\.com\/)([\w.-]+\/[\w.-]+)\/?$/i
        .exec(remote)
    return parts &&
      "github.com/" + parts[1].replace(/\.git$/i, "").toLowerCase() === repository.toLowerCase()
  })
  if (!matches) {
    throw new ContextError("REPOSITORY_MISMATCH", "Git remote does not match the PR repository")
  }
}

function gitEnv() {
  const env = { ...process.env }
  for (const key of ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE"]) {
    delete env[key]
  }
  return env
}

export async function worktreeRoot(cwd: string) {
  const { stdout } = await promisify(execFile)("git", ["rev-parse", "--show-toplevel"], {
    cwd,
    env: gitEnv(),
    timeout: 10000,
  })
  return realpath(stdout.trim())
}

function inside(child: string, parent: string) {
  const rel = relative(parent, child)
  return rel === "" || (rel !== ".." && !rel.startsWith(".." + sep) && !isAbsolute(rel))
}

async function nearestExisting(path: string) {
  let current = resolve(path)
  for (;;) {
    try {
      return await realpath(current)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error
      const parent = dirname(current)
      if (parent === current) {
        throw new ContextError("INVALID_ARGUMENT", "cacheDir must be outside every Git worktree")
      }
      current = parent
    }
  }
}

function rejectInside(path: string, trees: string[]) {
  if (trees.some((tree) => inside(path, tree))) {
    throw new ContextError("INVALID_ARGUMENT", "cacheDir must be outside every Git worktree")
  }
}

async function worktrees(roots: string[]) {
  return Promise.all(roots.map((root) => worktreeRoot(root)))
}

// Match the native index check: reject a path whose nearest existing ancestor
// is inside any worktree. Call this before creating or reading snapshots.
export async function assertCacheOutsideWorktrees(directory: string, roots: string[]) {
  rejectInside(await nearestExisting(directory), await worktrees(roots))
}

// Recheck after creating the directory so a replaced symlink cannot land inside
// a worktree between the ancestor check and the first snapshot write.
export async function ensureCacheOutsideWorktrees(directory: string, roots: string[]) {
  const trees = await worktrees(roots)
  rejectInside(await nearestExisting(directory), trees)
  await mkdir(directory, { recursive: true, mode: 0o700 })
  const resolved = await realpath(directory)
  rejectInside(resolved, trees)
  return resolved
}

export interface LocalResult {
  head: string | null
  generation: string
  limited: boolean
  hits: {
    addition?: boolean
    path: string
    kind: string
    span: { text: string; start: number; end: number; handle: string }
  }[]
}

const require = createRequire(import.meta.url)

function enginePath(platform: string) {
  const name = "@phodal/memora-sdk-" + platform
  const version = require("../package.json").optionalDependencies[name]
  if (!version) throw new ContextError("UNSUPPORTED_PLATFORM", "Unsupported platform " + platform)
  const manifest = name + "/package.json"
  let path: string
  try {
    path = require.resolve(manifest)
  } catch {
    throw new ContextError(
      "ENGINE_MISSING",
      `Missing ${name}@${version}. Run npm install --include=optional. Linux requires glibc.`,
    )
  }
  const installed = require(path)
  if (installed.name !== name || installed.version !== version) {
    throw new ContextError("ENGINE_VERSION", `Expected ${name}@${version}. Reinstall the SDK.`)
  }
  return join(dirname(path), process.platform === "win32" ? "memora-context.exe" : "memora-context")
}

export class Engine {
  private readonly child
  private readonly pending = new Map<
    number,
    { resolve: (v: any) => void; reject: (e: Error) => void }
  >()
  private nextId = 1
  private readonly exit
  private closed = false

  constructor(root: string, index?: { directory: string; scope: string }) {
    const platform = process.platform + "-" + process.arch
    const path = enginePath(platform)
    const args = index ? ["--index-directory", index.directory, index.scope] : []
    const child = this.child = spawn(path, args, {
      cwd: root,
      windowsHide: true,
      stdio: ["pipe", "pipe", "ignore"],
    })
    this.exit = new Promise<void>((resolve) =>
      child.once("close", () => {
        this.fail(new ContextError("ENGINE_EXIT", "Memora engine stopped"))
        resolve()
      })
    )
    child.once(
      "error",
      () => this.fail(new ContextError("ENGINE_START", "Cannot start Memora for " + platform)),
    )
    child.stdin.on("error", () => this.fail(new ContextError("ENGINE_EXIT", "Memora input closed")))
    createInterface({ input: child.stdout }).on("line", (line) => {
      try {
        const result = JSON.parse(line)
        if (result.id == null) {
          this.fail(new ContextError(
            "ENGINE_VERSION",
            "The installed native Memora package uses an older protocol without request IDs. The SDK and native package must match version; upgrade both together.",
          ))
          return
        }
        const next = this.pending.get(result.id)
        if (!next) {
          this.fail(new ContextError("ENGINE_VERSION", "Unexpected Memora response ID"))
          return
        }
        this.pending.delete(result.id)
        if (result.error) {
          const code = /unknown or expired/.test(result.error)
            ? "HANDLE_EXPIRED"
            : /stale context|workspace changed/.test(result.error)
            ? "STALE_VERSION"
            : /index already in use/.test(result.error)
            ? "INDEX_IN_USE"
            : /index preparation cancelled/.test(result.error)
            ? "ABORTED"
            : "ENGINE_ERROR"
          next.reject(new ContextError(code, result.error, "local"))
        } else next.resolve(result.value)
      } catch {
        this.fail(new ContextError("ENGINE_ERROR", "Invalid Memora response"))
      }
    })
  }

  private fail(error: Error) {
    if (this.closed) return
    this.closed = true
    for (const request of this.pending.values()) request.reject(error)
    this.pending.clear()
    this.child.stdin.end()
  }

  request<T>(op: string, params = {}, signal?: AbortSignal): Promise<T> {
    if (this.closed) return Promise.reject(new ContextError("CLOSED", "Workspace closed"))
    if (signal?.aborted) return Promise.reject(signal.reason)
    const id = this.nextId++
    const cancel = () => {
      void this.request("cancel", { target: id }).catch(() => {})
    }
    const response = new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.child.stdin.write(JSON.stringify({ id, op, ...params }) + "\n")
    })
    if (!signal) return response
    signal.addEventListener("abort", cancel, { once: true })
    return response.finally(() => signal.removeEventListener("abort", cancel))
  }

  async close() {
    this.fail(new ContextError("CLOSED", "Workspace closed"))
    await this.exit
  }
}
