import { execFile, spawn } from "node:child_process"
import { createInterface } from "node:readline"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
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

export interface LocalResult {
  head: string | null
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
  private readonly pending: { resolve: (v: any) => void; reject: (e: Error) => void }[] = []
  private readonly exit
  private closed = false

  constructor(root: string) {
    const platform = process.platform + "-" + process.arch
    const path = enginePath(platform)
    const child = this.child = spawn(path, [], {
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
      const next = this.pending.shift()
      if (!next) return
      try {
        const result = JSON.parse(line)
        if (result.error) {
          const code = /unknown or expired/.test(result.error)
            ? "HANDLE_EXPIRED"
            : /stale context|workspace changed/.test(result.error)
            ? "STALE_VERSION"
            : "ENGINE_ERROR"
          next.reject(new ContextError(code, result.error, "local"))
        } else next.resolve(result.value)
      } catch {
        next.reject(new ContextError("ENGINE_ERROR", "Invalid Memora response"))
      }
    })
  }

  private fail(error: Error) {
    this.closed = true
    for (const request of this.pending.splice(0)) request.reject(error)
  }

  request<T>(op: string, params = {}): Promise<T> {
    if (this.closed) return Promise.reject(new ContextError("CLOSED", "Workspace closed"))
    return new Promise((resolve, reject) => {
      this.pending.push({ resolve, reject })
      this.child.stdin.write(JSON.stringify({ op, ...params }) + "\n")
    })
  }

  async close() {
    if (!this.closed) {
      this.fail(new ContextError("CLOSED", "Workspace closed"))
      this.child.stdin.end()
    }
    await this.exit
  }
}
