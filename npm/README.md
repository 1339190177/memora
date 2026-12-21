# @phodal/memora

Memora is a local-first context engine for coding agents. It helps agents trace
code across files, find related tests and recall approved project decisions.
This package runs the native Rust CLI on macOS, Linux (glibc), and Windows,
on x64 and ARM64.

```sh
npx @phodal/memora --help
npm install -g @phodal/memora
memora --version
memora --project . discover
memora --project . web
```

The package contains prebuilt binaries for all six targets. There is no
postinstall download or Rust toolchain requirement. The launcher passes arguments
and stdio directly to the matching binary, including for MCP.

Keep the workbench URL and database private. Review records before making them
available to agents. See the [project documentation](https://github.com/phodal/memora)
for import, review, MCP configuration, and optional local inference.
