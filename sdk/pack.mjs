import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { copyFile, mkdir, readFile, stat, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"

const manifest = async (dir) => JSON.parse(await readFile(join(dir, "package.json"), "utf8"))
const sdk = await manifest("context")
const dest = resolve("../artifacts/sdk-v" + sdk.version)
const checksums = []
await mkdir(dest, { recursive: true })

async function pack(dir, binary) {
  const args = ["pack", "./" + dir, "--ignore-scripts", "--json", "--pack-destination", dest]
  const [pkg] = JSON.parse(execFileSync(process.execPath, [process.env.npm_execpath, ...args]))
  const files = pkg.files.map((f) => f.path).sort()
  if (binary) {
    assert.deepEqual(files, ["LICENSE", binary, "package.json"])
  } else {
    assert.ok(files.includes("dist/index.js") && files.includes("dist/index.d.ts"))
    assert.ok(pkg.unpackedSize < 1024 * 1024, "Unexpected binary in JavaScript package")
  }
  const hash = createHash("sha256").update(await readFile(join(dest, pkg.filename))).digest("hex")
  checksums.push(hash + "  " + pkg.filename)
  console.log(pkg.filename, pkg.size, "bytes packed,", pkg.unpackedSize, "unpacked")
}

for (const os of sdk.os) {
  for (const cpu of sdk.cpu) {
    const dir = "native/" + os + "-" + cpu
    const pkg = await manifest(dir)
    const binary = os === "win32" ? "memora-context.exe" : "memora-context"
    assert.equal(pkg.name, sdk.name + "-" + os + "-" + cpu)
    assert.equal(pkg.version, sdk.optionalDependencies[pkg.name])
    assert.deepEqual(pkg.os, [os])
    assert.deepEqual(pkg.cpu, [cpu])
    assert.deepEqual(pkg.libc, os === "linux" ? ["glibc"] : undefined)
    const info = await stat(join(dir, binary))
    assert.ok(info.isFile() && info.size > 0, "Expected " + binary)
    if (os !== "win32") assert.ok(info.mode & 0o111, "Expected an executable in " + dir)
    await copyFile("../LICENSE", join(dir, "LICENSE"))
    await pack(dir, binary)
  }
}
await pack("connectors")
await pack("context")
await writeFile(join(dest, "SHA256SUMS"), checksums.join("\n") + "\n")
