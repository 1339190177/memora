// Run from sdk/. The approved release files are immutable across retries.
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { setTimeout as wait } from "node:timers/promises"

const registry = "https://registry.npmjs.org/"
const publish = process.argv[2] === "--publish"
assert.ok(publish || process.argv[2] === "--check", "Specify --check or --publish")
const sdk = JSON.parse(readFileSync("context/package.json", "utf8"))
const version = sdk.version
assert.match(version, /^\d+\.\d+\.\d+$/)
const dir = "../artifacts/sdk-v" + version + "/"
const checksums = new Map(
  readFileSync("releases/" + version + ".sha256", "utf8").trim().split("\n").map((line) => {
    const [hash, filename] = line.split("  ")
    return [filename, hash]
  }),
)

function checkPackage(folder, name) {
  const filename = name.slice(1).replace("/", "-") + "-" + version + ".tgz"
  const path = dir + filename
  const bytes = readFileSync(path)
  assert.equal(createHash("sha256").update(bytes).digest("hex"), checksums.get(filename), filename)
  const pkg = JSON.parse(execFileSync("tar", ["-xOf", path, "package/package.json"]))
  assert.equal(pkg.name, name)
  assert.equal(pkg.version, version)
  assert.deepEqual(pkg, JSON.parse(readFileSync(folder + "/package.json", "utf8")))
  return { name, path, integrity: "sha512-" + createHash("sha512").update(bytes).digest("base64") }
}

// Check all bytes, names and versions before the first registry write.
const packages = []
for (const os of sdk.os) {
  for (const cpu of sdk.cpu) {
    const target = os + "-" + cpu
    const name = "@phodal/memora-sdk-" + target
    assert.equal(sdk.optionalDependencies[name], version)
    packages.push(checkPackage("native/" + target, name))
  }
}
assert.equal(Object.keys(sdk.optionalDependencies).length, packages.length)
packages.push(checkPackage("connectors", "@phodal/memora-connectors"))
packages.push(checkPackage("context", "@phodal/memora-sdk"))
assert.equal(checksums.size, packages.length)

async function verified(pkg) {
  const response = await fetch(registry + pkg.name.replace("/", "%2f") + "/" + version, {
    headers: { "cache-control": "no-cache" },
    signal: AbortSignal.timeout(20000),
  })
  if (response.status === 404) return false
  assert.ok(response.ok, pkg.name + " registry status " + response.status)
  const meta = await response.json()
  assert.equal(meta.dist.integrity, pkg.integrity, "Registry content differs for " + pkg.name)
  return true
}

// npm skips authentication for existing versions. Check every trust binding
// even on a no-op rerun, discarding the short-lived grant without logging it.
async function verifyTrust(name) {
  const url = new URL(process.env.ACTIONS_ID_TOKEN_REQUEST_URL)
  url.searchParams.set("audience", "npm:registry.npmjs.org")
  const identity = await fetch(url, {
    headers: { Authorization: "Bearer " + process.env.ACTIONS_ID_TOKEN_REQUEST_TOKEN },
    redirect: "error",
    signal: AbortSignal.timeout(20000),
  })
  if (!identity.ok) throw new Error("GitHub OIDC status " + identity.status)
  const { value } = await identity.json()
  if (!value) throw new Error("Missing GitHub OIDC identity")
  const path = "-/npm/v1/oidc/token/exchange/package/" + name.replace("/", "%2f")
  const grant = await fetch(registry + path, {
    method: "POST",
    headers: { Authorization: "Bearer " + value },
    redirect: "error",
    signal: AbortSignal.timeout(20000),
  })
  if (!grant.ok || !(await grant.json()).token) {
    throw new Error("Check npm Trusted Publisher for " + name + " (HTTP " + grant.status + ")")
  }
  console.log("Trusted publisher verified", name)
}

if (publish) {
  if (!process.env.ACTIONS_ID_TOKEN_REQUEST_URL || !process.env.ACTIONS_ID_TOKEN_REQUEST_TOKEN) {
    throw new Error("The release job needs GitHub Actions id-token: write")
  }
  for (const pkg of packages) await verifyTrust(pkg.name)
}

async function submit(pkg) {
  if (await verified(pkg)) {
    console.log("Already verified", pkg.name, version)
    return
  }
  const args = [
    "publish",
    pkg.path,
    "--registry=" + registry,
    "--access=public",
    "--ignore-scripts",
  ]
  if (!publish) args.push("--dry-run")
  execFileSync("npm", args, { stdio: "inherit" })
}

// npm can accept a new name minutes before its public metadata becomes visible.
// Never repeat a PUT while it is processing. Poll only the outstanding versions.
async function publishBatch(batch) {
  for (const pkg of batch) await submit(pkg)
  if (!publish) return
  const deadline = Date.now() + 15 * 60_000
  const pending = new Set(batch)
  while (pending.size) {
    for (const pkg of pending) {
      if (await verified(pkg)) {
        pending.delete(pkg)
        console.log("Verified", pkg.name, version)
      }
    }
    if (!pending.size) return
    const names = [...pending].map((pkg) => pkg.name).join(", ")
    if (Date.now() >= deadline) throw new Error("Registry verification timed out for " + names)
    console.log("Waiting for npm to process", names)
    await wait(15000)
  }
}

// The connector is independent. The SDK must not become visible before its engines.
await publishBatch(packages.slice(0, -1))
await publishBatch(packages.slice(-1))
