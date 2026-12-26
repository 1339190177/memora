# Releasing Memora

Use a stable version such as `0.0.2`. Set the same version in `Cargo.toml`,
`desktop/Cargo.toml`, and `npm/package.json`. Refresh both Cargo lockfiles with
`cargo check` and `node desktop/cargo.mjs check` using the desktop prerequisites
in the [build guide](guide.md#build-the-macos-app-from-source). Commit the manifests and locks together.

## GitHub

Run the [Release workflow](https://github.com/phodal/memora/actions/workflows/release.yml)
from main with **publish** unchecked to test packaging. Each hosted runner runs
its native CLI against a temporary project. The macOS jobs also build and sign
the app. The package job assembles the six binaries, checks the npm archive
and tests an offline install. Inspect the resulting `release` artifact.

To publish, use **one** of these paths after CI passes.

- Run `gh workflow run release.yml --ref main -f publish=true` to create the tag at the workflow commit and publish the release.
- Push a matching tag such as `v0.0.2` to run the same workflow for a specific commit.

Only the publish job gets write access. It verifies checksums, uploads to a
draft, then publishes the draft. Check for a partial draft before retrying a
failed upload. The desktop apps are ad-hoc signed and have no Apple notarization.

## npm

Publish the exact GitHub tarball from a fresh directory. Keep npm credentials
on the publishing machine. The workflow does not publish to the registry.

```sh
version=0.0.2
(
  set -eu
  cd "$(mktemp -d)"
  gh release download "v$version" --repo phodal/memora
  shasum -a 256 -c SHA256SUMS
  pkg="phodal-memora-$version.tgz"
  tar -tzf "$pkg"
  npm publish "./$pkg" --access public --ignore-scripts --registry=https://registry.npmjs.org
  npx --yes "@phodal/memora@$version" --version
)
```

Expect only package metadata, README, MITNC-1.1 license, launcher and six executables.
Never publish a checkout, local build directory, memory database or model cache.
