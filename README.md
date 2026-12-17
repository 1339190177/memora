<p align="center"><img src="web/memora.svg" width="88" alt="Memora"></p>

# Memora

[![CI](https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/phodal/memora/actions/workflows/ci.yml)

**English** · [简体中文](README.zh-CN.md)

**Give your coding agents a shared memory you can review.**

Memora reads local coding sessions and project rules, keeps the evidence in SQLite, and lets you decide what agents can recall through the Model Context Protocol (MCP). It ships as a Rust library, a CLI, a browser workbench, and an optional macOS desktop app.

Suppose one agent discovers that your release build needs a particular test. You can check the original conversation, approve a one-line rule, and let another agent recall it on the next release. Revoke it when the build changes.

[Quick start](#quick-start) · [Workbench](#workbench) · [MCP](#connect-an-mcp-client) · [Local models](#optional-local-models) · [Privacy](#privacy) · [Contributing](#contributing) · [License](#license)

![Atlas project overview showing four suggestions, one conflict, and five approved memories](docs/screenshots/overview.jpg)

[Download the offline HTML tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) · [View source](docs/demo.html)

Open the saved file in a browser and use ← and → to explore four read-only views. These screenshots and HTML snapshots come from a running Memora workbench seeded with synthetic Atlas project rules. No model or server is required to view them.

## Quick start

Use a recent stable Rust toolchain with the 2024 edition, a C compiler for bundled SQLite, and a POSIX shell. This demo uses a temporary home, one synthetic rule, and no models or API keys.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo build --locked

demo=$(mktemp -d)
mkdir -p "$demo/project" "$demo/home"
printf '%s\n' 'Run cargo test before release' > "$demo/project/AGENTS.md"
demo_memora() {
  target/debug/memora --project "$demo/project" --home "$demo/home" "$@"
}

demo_memora scan
demo_memora search cargo
demo_memora recall cargo

summary=$(demo_memora distill 'Before release, run cargo test' 1)
demo_memora explain "$summary"
demo_memora review "$summary" approve
demo_memora recall cargo --budget 200

demo_memora review "$summary" revoke
demo_memora recall cargo
```

The first import gets ID `1` in the empty database. `search` finds that record immediately. The three `recall` calls show how review controls visibility.

| When | Expected `selected` IDs |
| --- | --- |
| After import | `[]` |
| After approval | Only the summary ID |
| After revocation | `[]` |

Run `demo_memora web` in the same shell to inspect the demo in your browser. Keep the access URL private.

## Use your own project

Install from the checkout, then switch to the project you want to index.

```sh
cargo install --path . --locked
cd /path/to/project
memora --project . discover
memora --project . scan
memora --project . inbox --limit 5
memora --project . web
```

Memora is an early prototype. It supports selected local formats from Codex, Claude Code, Cursor, Qoder, Pi, and OpenCode, along with project files such as `AGENTS.md`. Run `discover` to check what it can read. Some formats require reading a header to identify the project.

| Task | Command |
| --- | --- |
| Check imported sources | `memora sources` |
| Include archived Codex sessions | `memora scan --archives` |
| Poll for changes in the foreground | `memora watch --seconds 60` |
| Search local history, including pending records | `memora search "release"` |
| Inspect a record and its evidence | `memora explain 42` |
| Combine two observations into a proposal | `memora distill "Run tests before release" 42 57` |
| Preview approved context within a UTF-8 byte budget | `memora recall "prepare release" --budget 4096` |

The CLI defaults to the current directory for project commands. Use `--db` before the subcommand to select another private database.

## Workbench

Run `memora web` to open the project picker, or `memora --project . web` to start in a project. Open the loopback URL printed in the terminal. The interface is currently in Simplified Chinese.

| View | What you can do |
| --- | --- |
| Global memory · 全局记忆 | Browse projects, search across the database, and revisit pinned summaries. |
| Project memory · 项目记忆 | Review suggestions in batches, resolve conflicts individually, and trace changes on the timeline. |
| Library · 资料库 | Filter by source or type, inspect evidence, and turn selected observations into a proposal. |
| Context Lab · 上下文 | Compare actual MCP recall with a trial that includes selected pending records. Trials do not change approvals. |
| Ask Memora · 问 Memora | Press ⌘J to ask a question, inspect citations, or turn an answer into a proposal for review. |

Opening a folder registers it. Choose **导入项目记录** to import its history. With the local chat model running, **开始整理** groups observations and proposes up to 24 ordinary suggestions per run, with conflicts listed separately. Check the evidence before approving a suggestion.

### From evidence to context

| Review suggestions | Resolve a conflict |
| --- | --- |
| [![Select two proposals and inspect the original project rule](docs/screenshots/review.jpg)](docs/screenshots/review.jpg) | [![Compare two competing import policies and their sources](docs/screenshots/conflict.jpg)](docs/screenshots/conflict.jpg) |
| Check the source of a proposed release checklist before approving a batch. | Decide whether a large import should be split or processed in the background. |

**Context Lab** shows which approved rules fit a task. Here, two release checks fit within a 512-byte budget. Pending suggestions remain available for a trial.

![Context Lab in dark mode with two selected rules using 163 of 512 bytes](docs/screenshots/context.jpg)

### macOS desktop

The optional desktop app uses a GPUI window, a WebView for the workbench, and Pero's native ChatPanel. It requires Node.js and local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit). The CLI and browser build independently.

From the Memora checkout, point the build script at the matching revisions.

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run
```

Tested with Pero `bab5d833` and GPUI Kit `e97fe438` (0.11.0). The wrapper applies Pero's patches to a build copy. The native panel supports local agents only. Switching projects resets native conversations. Browser conversations are separate.

## Connect an MCP client

Configure one stdio server per project. Use the same absolute project path and database across clients, and give each client a distinct `--agent` label. If your client cannot find `memora` on its PATH, use the absolute path to the installed executable.

```json
{
  "mcpServers": {
    "memora": {
      "command": "memora",
      "args": ["--project", "/path/to/project", "mcp", "--agent", "editor"]
    }
  }
}
```

The server starts without scanning. Import and review records separately.

- `memory.search` and `memory.list` read current, approved project memories.
- `memory.recall` assembles task context within a byte budget. `memory.explain` returns contributing agent labels without source paths or transcripts.
- `memory.store`, `memory.update`, and `memory.supersede` submit proposals. Approval stays with the human reviewer.

To embed the core in Rust, run `cargo add memora --path ../memora --no-default-features` from a sibling crate. `Center::open(db_path, project_dir)` binds a project. See the [lifecycle tests](tests/lifecycle.rs) for a complete example.

## Optional local models

Manual review, full-text search, and keyword recall work without inference. For semantic retrieval, run the services you need in separate terminals. Use trusted offline llama.cpp servers, keep weights outside the repository, and replace the model paths below.

| Loopback port | Purpose | When needed |
| --- | --- | --- |
| `18884` | Chat, consolidation, English translations | Generating suggestions, asking questions, or building a bilingual index |
| `18885` | Qwen3 embeddings | Building or querying a vector index |
| `18886` | BGE reranking | Selecting up to three results from a pool of 16 |

<details>
<summary>llama.cpp launch commands and model requirements</summary>

Use a chat model that supports JSON Schema output through `/v1/chat/completions`.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18884 \
  -m /path/to/chat-model.gguf -c 24576 -np 1 --reasoning off
```

For embeddings, use Qwen3-Embedding-0.6B Q8_0 with 1,024 dimensions and the exact alias shown here.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18885 \
  --alias Qwen3-Embedding-0.6B-Q8_0 -m /path/to/Qwen3-Embedding-0.6B-Q8_0.gguf \
  --embedding --pooling last -c 8192 -b 8192 -ub 8192 -np 1
```

For reranking, use a server with `/v1/rerank` support and BGE-reranker-v2-m3 Q8_0.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18886 \
  --alias bge-reranker-v2-m3 -m /path/to/bge-reranker-v2-m3-Q8_0.gguf \
  --reranking -c 8192 -b 8192 -ub 8192 -np 1
```

</details>

After scanning, run `memora consolidate` to propose summaries. Use `memora embed` to index approved records and current suggestions. Add `--history` to include pending observations, or `--english` to generate English translations of Chinese summaries for long English queries. Translations assist scoring only. Results and citations retain the source text.

Indexed projects combine lexical and vector matches. Reranking can return zero to three results. If the reranker is unavailable, Memora falls back to the first three candidates. If embeddings are unavailable, keyword retrieval still works.

### Agent Client Protocol

Memora starts an ACP session when you send a message. On macOS, the local OpenCode option uses a temporary home, an empty working directory, and a loopback-only network policy when `sandbox-exec` is available. The built-in agent uses the local chat model. Project chat recalls approved memories by default. You can explicitly attach a record for review.

## Privacy

- **Keep the database private.** The default is `~/.local/share/memora/center.sqlite3`. It contains plaintext history, paths, saved conversations, indexes, and model caches. Keep it outside repositories and synced folders.
- **Protect the workbench URL.** Its temporary key grants access to the entire database. The initial project selection only controls the opening view. Stop the process to invalidate the URL.
- **Review what leaves your machine.** MCP clients may forward approved text to their model providers. External ACP agents in the browser receive your typed prompt and project path and may have independent filesystem and network access. A local proxy can also forward data remotely.
- **Revocation affects future recall.** It preserves history and audit records. Project scoping assumes a trusted local user. Agent labels do not authenticate callers.

## Contributing

Use synthetic fixtures for issues, tests, and screenshots. Include the command you ran, the expected result, and the result you observed. Avoid attaching real transcripts, workbench URLs, or database files.

Run these checks from the repository root with Rust and Python 3 installed.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

More documentation in Chinese · [Architecture and source formats](docs/architecture.md) · [Reference projects](docs/references.md).

## License

Memora is distributed under the [MIT License](LICENSE).
