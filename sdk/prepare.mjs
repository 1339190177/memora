import { copyFile, cp, rm } from "node:fs/promises"

for (const name of ["context", "connectors"]) {
  await rm(name + "/dist", { recursive: true, force: true })
  await cp("dist/" + name, name + "/dist", { recursive: true })
  await copyFile("../LICENSE", name + "/LICENSE")
}
