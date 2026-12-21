// Exercise npm's actual platform filtering. CI uses tiny stand-ins for the six
// executables. Pass --release to serve the exact tarballs from pack:release.
import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { createHash } from "node:crypto"
import { createServer } from "node:http"
import { once } from "node:events"
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { promisify } from "node:util"

const run = promisify(execFile)
const temp = await mkdtemp(join(tmpdir(), "memora-install-"))
const release = process.argv.includes("--release")
const manifest = async (dir) => JSON.parse(await readFile(join(dir, "package.json"), "utf8"))
const sdk = await manifest("context")
const metadata = new Map()
const archives = new Map()
const downloads = []
const server = createServer((req, res) => {
  const key = decodeURIComponent(req.url.slice(1))
  if (archives.has(key)) {
    downloads.push(key)
    res.end(archives.get(key))
  } else if (metadata.has(key)) {
    res.setHeader("Content-Type", "application/json")
    res.end(JSON.stringify(metadata.get(key)))
  } else {
    res.writeHead(404).end()
  }
})

async function npm(cwd, ...args) {
  return run(process.execPath, [process.env.npm_execpath, ...args, "--ignore-scripts"], {
    cwd,
    timeout: 60000,
    env: { ...process.env, npm_config_userconfig: join(temp, "empty.npmrc") },
  })
}

async function serve(dir, registry) {
  const pkg = await manifest(dir)
  const { name, version } = pkg
  const file = name.slice(1).replace("/", "-") + "-" + version + ".tgz"
  if (!release) {
    let path = resolve(dir)
    if (dir.startsWith("native/")) {
      path = join(temp, dir)
      await mkdir(path, { recursive: true })
      await writeFile(join(path, "package.json"), JSON.stringify(pkg))
      await writeFile(join(path, pkg.files[0]), name)
    }
    await npm(temp, "pack", path, "--offline")
  }
  const dest = release ? "../artifacts/sdk-v" + sdk.version : temp
  const data = await readFile(join(dest, file))
  const integrity = "sha512-" + createHash("sha512").update(data).digest("base64")
  const dist = { integrity, tarball: registry + file }
  archives.set(file, data)
  metadata.set(name, {
    name,
    "dist-tags": { latest: version },
    versions: { [version]: { ...pkg, dist } },
  })
}

async function install(registry, os, cpu, omit = false) {
  const target = os + "-" + cpu
  const cwd = join(temp, target + (omit ? "-omit" : ""))
  await mkdir(cwd)
  await writeFile(join(cwd, "package.json"), '{"private":true}')
  downloads.length = 0
  await npm(
    cwd,
    "install",
    sdk.name,
    "@phodal/memora-connectors",
    "--registry=" + registry,
    "--cache=" + join(cwd, "cache"),
    "--no-audit",
    "--no-fund",
    "--os=" + os,
    "--cpu=" + cpu,
    "--libc=glibc",
    omit ? "--omit=optional" : "--include=optional",
  )
  const scope = join(cwd, "node_modules/@phodal")
  const natives = (await readdir(scope)).filter((f) => f.startsWith("memora-sdk-"))
  assert.deepEqual(natives, omit ? [] : ["memora-sdk-" + target])
  const engine = "phodal-memora-sdk-" + target + "-" + sdk.version + ".tgz"
  const fetched = downloads.filter((file) => /^phodal-memora-sdk-[a-z]/.test(file))
  assert.deepEqual(fetched, omit ? [] : [engine])
  const bytes = downloads.reduce((n, file) => n + archives.get(file).length, 0)
  console.log(target, omit ? "no engine" : "one engine", bytes, "downloaded bytes")
  if (omit) {
    await run(process.execPath, [
      "--input-type=module",
      "-e",
      `
      import assert from "node:assert/strict"
      import { WorkspaceContext } from "@phodal/memora-sdk"
      await assert.rejects(WorkspaceContext.open({root:"."}), {code:"ENGINE_MISSING"})
    `,
    ], { cwd })
  } else if (os === process.platform && cpu === process.arch) {
    if (release) {
      await writeFile(join(cwd, "workspace.test.mjs"), await readFile("test/workspace.test.mjs"))
      console.log((await run(process.execPath, ["--test", "workspace.test.mjs"], { cwd })).stdout)
    }
    const directory = join(scope, natives[0])
    const pkg = await manifest(directory)
    pkg.version = "0.0.0"
    await writeFile(join(directory, "package.json"), JSON.stringify(pkg))
    await run(process.execPath, [
      "--input-type=module",
      "-e",
      `
        import assert from "node:assert/strict"
        import { WorkspaceContext } from "@phodal/memora-sdk"
        await assert.rejects(WorkspaceContext.open({root:"."}), {code:"ENGINE_VERSION"})
      `,
    ], { cwd })
  }
}

try {
  server.listen(0, "127.0.0.1")
  await once(server, "listening")
  const registry = "http://127.0.0.1:" + server.address().port + "/"
  await serve("context", registry)
  await serve("connectors", registry)
  for (const os of sdk.os) {
    for (const cpu of sdk.cpu) await serve("native/" + os + "-" + cpu, registry)
  }
  for (const os of sdk.os) {
    for (const cpu of sdk.cpu) await install(registry, os, cpu)
  }
  await install(registry, process.platform, process.arch, true)
} finally {
  server.close()
  await rm(temp, { recursive: true, force: true })
}
