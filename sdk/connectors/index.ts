/** The connector may be used independently. Only metadata and text are returned. */
export interface PullOptions {
  owner: string
  repo: string
  number: number
  /** Only sent to api.github.com. Never included in the source or errors. */
  token?: string
  include?: readonly ("reviews" | "reviewComments" | "issueComments")[]
}
type Kind = "test_change" | "review" | "review_comment" | "issue_comment" | "pull_request"
interface Entry {
  recordId: string
  kind: Kind
  text: string
  url: string
  metadata: Record<string, string | number | null>
}
export interface GitHubPullRequest {
  readonly repository: string
  load(
    signal: AbortSignal,
  ): Promise<{ sourceId: string; records: Entry[]; additions: [string, string][] }>
}

function parse(input: PullOptions | string): PullOptions {
  if (typeof input !== "string") return input
  const match = /^https:\/\/github\.com\/([^/]+)\/([^/]+)\/pull\/(\d+)\/?(?:[?#].*)?$/.exec(input)
  if (!match) throw new TypeError("Expected https://github.com/owner/repo/pull/number")
  return { owner: match[1], repo: match[2], number: Number(match[3]) }
}

type Item = {
  id: number
  title?: string
  body?: string | null
  html_url: string
  state?: string
  path?: string
  line?: number | null
  original_line?: number
  side?: string
  commit_id?: string
  original_commit_id?: string
  pull_request_review_id?: number
  user?: { login: string } | null
  updated_at?: string
  submitted_at?: string
}
type Pull = Item & {
  base: { repo: { id: number }; sha: string }
  head: { sha: string }
  merge_commit_sha?: string
  merged: boolean
  comments: number
  review_comments: number
  changed_files: number
}
function isTestFile(path: string) {
  const file = path.slice(path.lastIndexOf("/") + 1)
  return /(^|\/)(tests?|specs?|__tests__)\//i.test(path) ||
    /^test_|[._](test|spec)\./i.test(file)
}

function record(item: Item, kind: Kind): Entry {
  if (!Number.isSafeInteger(item.id) || typeof item.html_url !== "string") {
    throw new Error("Invalid GitHub record")
  }
  const label = kind === "review" ? item.state : item.title
  return {
    recordId: kind + "/" + item.id,
    kind,
    url: item.html_url,
    text: [label, item.body].filter(Boolean).join("\n\n"),
    metadata: {
      author: item.user?.login ?? null,
      updatedAt: item.updated_at ?? item.submitted_at ?? null,
      path: item.path ?? null,
      line: item.line ?? null,
      side: item.side ?? null,
      originalCommit: item.original_commit_id ?? null,
      originalLine: item.original_line ?? null,
      commit: item.commit_id ?? null,
      reviewId: item.pull_request_review_id ?? null,
    },
  }
}

export function githubPullRequest(input: PullOptions | string): GitHubPullRequest {
  const { owner, repo, number, token, include = ["reviews", "reviewComments", "issueComments"] } =
    parse(input)
  if (
    ![owner, repo].every((part) => /^[\w.-]+$/.test(part) && !/^\.+$/.test(part)) ||
    !Number.isSafeInteger(number) || number < 1
  ) throw new TypeError("Invalid GitHub pull request")
  const repository = `github.com/${owner}/${repo}`.toLowerCase()
  const root = `https://api.github.com/repos/${owner}/${repo}`
  const endpoint = `/pulls/${number}`
  const groups = new Set(include)
  const sensitive =
    /private key-----|authorization: bearer |ghp_|github_pat_|sk-proj-|akia|password=|api_key=|xoxb-/i
  return Object.freeze({
    repository,
    async load(signal: AbortSignal) {
      let remaining = 32 * 1024 * 1024
      async function get<T>(route: string): Promise<T> {
        const response = await fetch(root + route, {
          headers: {
            Accept: "application/vnd.github+json",
            "User-Agent": "memora-connectors",
            ...(token ? { Authorization: "Bearer " + token } : {}),
          },
          redirect: "error",
          signal: AbortSignal.any([signal, AbortSignal.timeout(30000)]),
        })
        if (!response.ok || !response.body) {
          await response.body?.cancel()
          throw new Error(`GitHub HTTP ${response.status} while reading ${route}`)
        }
        const chunks: Uint8Array[] = []
        for await (const chunk of response.body) {
          remaining -= chunk.length
          if (remaining < 0) throw new Error("GitHub snapshot exceeds 32 MiB")
          chunks.push(chunk)
        }
        return JSON.parse(Buffer.concat(chunks).toString("utf8"))
      }
      const pull = await get<Pull>(endpoint)
      const main = record(pull, "pull_request")
      Object.assign(main.metadata, {
        base: pull.base.sha,
        head: pull.head.sha,
        merge: pull.merged ? pull.merge_commit_sha : null,
        state: pull.state,
      })
      const records = [main]
      async function collect(route: string, kind: Kind, expected?: number) {
        const ids = new Set<number>()
        for (let page = 1;; page++) {
          if (page > 100) throw new Error("Too many GitHub pages")
          const items = await get<Item[]>(`${route}?per_page=100&page=${page}`)
          if (!Array.isArray(items)) throw new Error("Incomplete GitHub collection")
          for (const item of items) {
            if (ids.has(item.id)) throw new Error("GitHub pagination changed, reopen the workspace")
            ids.add(item.id)
            records.push(record(item, kind))
          }
          if (items.length < 100) break
        }
        if (expected !== undefined && expected !== ids.size) {
          throw new Error("Incomplete GitHub snapshot")
        }
      }
      if (groups.has("reviews")) await collect(endpoint + "/reviews", "review")
      if (groups.has("reviewComments")) {
        await collect(endpoint + "/comments", "review_comment", pull.review_comments)
      }
      if (groups.has("issueComments")) {
        await collect(`/issues/${number}/comments`, "issue_comment", pull.comments)
      }
      // Hints only. Never present patch text as a local hit.
      const additions: [string, string][] = []
      if (pull.changed_files > 0) {
        const files = await get<{ filename: string; patch?: string }[]>(
          endpoint + "/files?per_page=100",
        )
        for (const { filename, patch } of files) {
          if (
            !patch || !filename || filename.length > 512 || sensitive.test(filename) ||
            sensitive.test(patch)
          ) continue
          const lines = patch.split("\n")
          for (let i = 0; i < lines.length;) {
            if (!lines[i].startsWith("+")) {
              i++
              continue
            }
            const start = i
            while (i < lines.length && lines[i].startsWith("+")) i++
            for (let j = start; j < i; j += 48) {
              const text = lines.slice(j, Math.min(i, j + 48)).map((l) => l.slice(1)).join("\n")
              if (
                text.trim().length < 24 || !text.includes("\n") || Buffer.byteLength(text) > 8192
              ) continue
              additions.push([filename, text])
              if (isTestFile(filename)) {
                records.push({
                  kind: "test_change",
                  recordId: "test-change/" + filename + "/" + j,
                  text,
                  url: pull.html_url + "/files",
                  metadata: { path: filename, commit: pull.head.sha, patchLine: j + 1 },
                })
              }
            }
          }
        }
      }
      const end = await get<Pull>(endpoint)
      if (
        pull.id !== end.id || pull.updated_at !== end.updated_at ||
        end.head.sha !== pull.head.sha ||
        end.comments !== pull.comments || end.review_comments !== pull.review_comments
      ) {
        throw new Error("GitHub PR changed during sync, reopen the workspace")
      }
      return {
        sourceId: `github:github.com:repo:${pull.base.repo.id}:pr:${pull.id}`,
        records: records.filter((item) => !sensitive.test(JSON.stringify(item))),
        additions,
      }
    },
  })
}
