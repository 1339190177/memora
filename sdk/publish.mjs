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

if (publish && !process.env.NODE_AUTH_TOKEN) throw new Error("NPM_TOKEN is missing")
for (const pkg of packages) {
  if (publish && await verified(pkg)) {
    console.log("Already verified", pkg.name, version)
    continue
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
  if (!publish) continue
  for (let attempt = 0; !await verified(pkg); attempt++) {
    if (attempt === 15) throw new Error("Registry verification timed out for " + pkg.name)
    await wait(5000)
  }
  console.log("Published and verified", pkg.name, version)
}
