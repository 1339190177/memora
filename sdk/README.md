# Memora TypeScript packages

[Usage](context/README.md) · [GitHub connector](connectors/README.md) · [Chinese guide](../docs/context-engine-sdk-typescript.md)

## Install from a GitHub release

Download the SDK, connectors and one platform archive. This example uses GitHub CLI, Node.js 24+ and a POSIX shell. npm installs all three from the downloaded files, including when registry access is unavailable.

```sh
version=0.1.1
target=$(node -p 'process.platform+"-"+process.arch')
gh release download "sdk-v$version" -R phodal/memora \
  -p "phodal-memora-sdk-$version.tgz" \
  -p "phodal-memora-connectors-$version.tgz" \
  -p "phodal-memora-sdk-$target-$version.tgz"
npm install --offline --ignore-scripts \
  "./phodal-memora-sdk-$version.tgz" \
  "./phodal-memora-connectors-$version.tgz" \
  "./phodal-memora-sdk-$target-$version.tgz"
```

## Develop locally

From this directory, build the host engine and install the local package links. These commands use a POSIX shell and the default Cargo target directory.

```sh
cargo build --locked -p memora-code --bin memora-context
target=$(node -p 'process.platform+"-"+process.arch')
cp ../target/debug/memora-context "native/$target/"
npm ci --ignore-scripts
npm test
npm run test:install
```

On Windows, copy `memora-context.exe` into the matching `native/win32-*` directory. The private build workspace resolves optional packages from `native/`. Consumers get exact versions from the SDK manifest. The install test uses a temporary loopback registry with tiny placeholder executables to check npm's download choices.

## Pack a release

Stage the [native engine workflow](../.github/workflows/sdk-native.yml) artifacts in the matching `native/<os>-<cpu>/` directories. Restore the Unix executable bits after unpacking workflow artifacts. Keep the platform packages and the SDK's optional dependency versions in sync.

```sh
npm run pack:release
npm run test:install -- --release
```

The first command creates eight tarballs and `SHA256SUMS` under `../artifacts/sdk-v<version>/`. The second serves those exact archives locally, checks six OS/CPU selections using npm and runs the workspace tests on the host. Publish the platform packages and the independent connector first. Check their registry integrity before publishing the SDK.

## Publish the prepared GitHub release to npm

Upload the packed archives and SHA256SUMS to the matching `sdk-v<version>` release.
Commit an independent copy of the reviewed SHA256SUMS as `sdk/releases/<version>.sha256`.
The [SDK npm release workflow](../.github/workflows/sdk-npm.yml) uses the version
in `sdk/context/package.json`. A dry run checks the release against that manifest,
compares package metadata with the checkout, and tests npm's selection of native engines.

Run the workflow on main with **Publish** enabled for a public release. Set up an npm
Trusted Publisher for each engine, connector and SDK with owner `phodal`,
repository `memora`, workflow `sdk-npm.yml`, direct publish permission and
no environment. Only the publish job receives GitHub OIDC permission.
It checks each package's npm token exchange, including on no-op reruns.
The npm CLI uses OIDC for uploads without a stored npm token. The release
job checks the verified files again and compares each public package's SHA-512
integrity with the archive. It allows up to 15 minutes per batch for npm to make
new packages visible. If a run fails, wait for accepted uploads to become visible
and rerun the failed job on the same commit. Matching versions are skipped and
conflicting versions block publication. The final step installs both public
packages without pins in an empty directory on Linux, checks their versions
and runs the workspace tests.
