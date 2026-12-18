<p align="center"><img src="web/memora.svg" width="88" alt="Memora"></p>

# Memora

[![CI](https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/phodal/memora/actions/workflows/ci.yml)

**English** · [简体中文](README.zh-CN.md)

**Turn coding sessions into project memory you can review.**

Memora is a local workspace for reviewing what your coding agents have learned. Compare sources, resolve conflicting suggestions, and preview the rules an agent would receive for its next task. Records stay on your machine. Only approved memories are eligible for MCP recall.

[Quick start](#quick-start) · [Workbench](#workbench) · [Local models](#optional-local-models) · [MCP](#connect-an-mcp-client) · [Command line](#command-line) · [Privacy](#privacy)

![Atlas project overview showing four suggestions, one conflict, and five approved memories](docs/screenshots/overview.jpg)

[Download the offline HTML tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) · [View source](docs/demo.html)

Open the saved file in a browser and use ← and → to explore four read-only views. These screenshots and HTML snapshots come from a running Memora workbench seeded with synthetic Atlas project rules. No model or server is required to view them.

## Quick start

**Download Memora 0.0.2 for macOS** · [Apple silicon](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-arm64.zip) · [Intel](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-x64.zip)

Unzip it, move **Memora.app** to Applications, and open it. The app is ad-hoc signed and lacks Apple notarization, so macOS may block the first launch.

Upgrading from 0.0.1? Replace the app manually once. Optional automatic updates start with 0.0.2.

Choose **Open folder (打开文件夹)** and select a project. Click **Import project records (导入项目记录)** to read its rules and local coding sessions. The interface is currently in Simplified Chinese.

- **Find a past decision.** Search **Library (资料库)** and inspect the original source.
- **Review a large history.** [Configure a local model](#optional-local-models), then choose **Project memory (项目记忆) → Start organizing (开始整理)**. Check the suggestions and click **Approve selected (采纳所选)**. Handle conflicts separately.
- **See what an agent would receive.** Open **Context (上下文)**, enter your next task, and click **Simulate recall (模拟召回)**.

### Try it without a model

Create a folder containing an `AGENTS.md` file with one line, `Run cargo test before release.`

1. Open this folder and click **导入项目记录**.
2. In **Library (资料库)**, select the rule and check its source. Click **Distill (提炼)**, enter `Run cargo test before release`, then choose **Create pending summary (创建待审摘要)**.
3. On the new summary, click **Approve memory (采纳记忆)** and confirm. The original record can stay pending.
4. Open **Context (上下文)**, enter `cargo` in **Current task (当前任务)**, and click **Simulate recall (模拟召回)**. Look for your approved summary under **Current MCP result (当前 MCP 结果)**.

## Workbench

For browser access on macOS, Linux, or Windows, [install the CLI](#command-line), run `memora web`, and open the private local URL it prints. Enter the absolute folder path on the machine running Memora.

| View | What you can do |
| --- | --- |
| Global memory · 全局记忆 | Browse projects, search across the database, and revisit pinned summaries. |
| Project memory · 项目记忆 | Review suggestions in batches, resolve conflicts individually, and trace changes on the timeline. |
| Library · 资料库 | Filter by source or type, inspect evidence, and turn selected observations into a proposal. |
| Context Lab · 上下文 | Compare actual MCP recall with a trial that includes selected pending records. Trials do not change approvals. |
| Ask Memora · 问 Memora | Press ⌘J to ask a question, inspect citations, or turn an answer into a proposal for review. |

Opening a Git project registers it and starts indexing tracked source files locally in the background. Choose **导入项目记录** to import its history. With the local chat model running, **开始整理** groups observations and proposes up to 24 ordinary suggestions per run, with conflicts listed separately. Check the evidence before approving a suggestion.

### First run

In an empty workspace, **Find recent projects (查找最近项目)** checks the first line of up to 128 recently modified Codex, Claude Code, Pi and Qoder session files. It lists up to five available folders. Selecting a Git project starts local code indexing. Importing session history requires a separate click.

With a trusted offline model running, choose **Import and organize (导入并整理)** or **Import only (仅导入)**. Without a model, import and distill records manually in Library. Today shows conflicts separately and previews up to three ordinary suggestions. Expand their sources before approving.

### Sync and connections

In **Project memory → 同步与接入**, choose a 1, 5, 15 or 60 minute interval. Sync is off by default. Each project remembers its setting. The workbench checks immediately and imports changes while running, even with the browser tab closed. Quitting the app or stopping the web server pauses sync until the next launch. Sync alone imports records. Enable **有变化时自动整理** to queue an initial review and process subsequent changes. The queue waits for a chat model started by Memora. Review suggestions stay pending until you decide. Building vectors for imported memories remains a manual step.

In **本地模型**, choose a trusted local `llama-server` on desktop, put it on PATH or set `MEMORA_LLAMA_SERVER`. Select a chat GGUF with structured output support (first shard for split files), then click **启动**. You can configure Qwen3 embeddings and BGE reranking separately and opt into startup per model. Memora does not download weights. It stops its own servers on exit and leaves external services running.

On macOS, **桌面应用更新** offers manual checks or optional checks at launch. Automatic updates are off by default. When enabled, the installed app checks the public GitHub release and downloads a newer build for your architecture. Requests include no memory content. Memora checks SHA-256 against GitHub metadata, bundle identity, version, architecture and code signature before asking you to restart. An ad hoc signature does not authenticate the publisher. A standalone development binary can only check for updates.

Select Codex (`.codex/config.toml`), Claude Code (`.mcp.json`) or Cursor (`.cursor/mcp.json`). Preview the configuration, then choose **创建项目配置**. Existing files are never overwritten. Merge just the Memora entry if needed. The config includes local executable, project and database paths. Keep it out of version control. Move Memora.app into Applications before setup and update the path if you move it later.

Only connect trusted clients. Reload the project, accept any client approval prompts, ask the agent to call `memory.list`, then click **刷新**. The timestamp shows the last successful tool call for that client label. To disconnect, remove the Memora entry and restart the client. Clients may send approved memories to their model providers.

### From evidence to context

| Review suggestions | Resolve a conflict |
| --- | --- |
| [![Select two proposals and inspect the original project rule](docs/screenshots/review.jpg)](docs/screenshots/review.jpg) | [![Compare two competing import policies and their sources](docs/screenshots/conflict.jpg)](docs/screenshots/conflict.jpg) |
| Check the source of a proposed release checklist before approving a batch. | Decide whether a large import should be split or processed in the background. |

**Context Lab** shows which approved rules fit a task. Here, two release checks fit within a 512-byte budget. Pending suggestions remain available for a trial.

![Context Lab in dark mode with two selected rules using 163 of 512 bytes](docs/screenshots/context.jpg)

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

Rust hosts can use [memora-memory](crates/memory) for ingestion and review, then attach [memora-context](crates/context) with `ContextEngine::for_store(&store)` for retrieval. Both crates work without a UI or a model service by default. See the [context tests](tests/context.rs).

To embed the core in Rust, run `cargo add memora --path ../memora --no-default-features` from a sibling crate. `Center::open(db_path, project_dir)` binds a project. See the [lifecycle tests](tests/lifecycle.rs) for a complete example.

## Optional local models

Manual review, full-text search, and keyword recall work without inference. For semantic retrieval, run the services you need in separate terminals. Use trusted offline llama.cpp servers, keep weights outside the repository, and replace the model paths below.

| Loopback port | Purpose | When needed |
| --- | --- | --- |
| `18884` | Chat, consolidation, English translations | Generating suggestions, asking questions, or building a bilingual index |
| `18885` | Qwen3 embeddings | Building or querying a vector index |
| `18886` | BGE reranking | Selecting up to three results from a pool of 16 |

Open **项目记忆 → 模型设置** to set the chat port, exact chat model ID and embedding port for this database. A blank ID selects the first catalog entry. Custom ports apply to interactive tasks. Background review and automatic code vectors use servers launched by Memora on primary ports `18884` and `18885` respectively. The CPU indexing helper uses an ephemeral loopback port. The workbench checks `/v1/models` on loopback when opening or refreshing the project. Catalog checks send no memory text. Manual review, the knowledge base and the timeline work before the first model run. Use `consolidate --port` to override the saved chat port for one run.

For an authenticated local chat server such as oMLX, set `MEMORA_CHAT_KEY_FILE` to a private file containing only the bearer key and `MEMORA_CHAT_KEY_PORT` to the trusted port before launching Memora. The built-in agent reads this file only for the matching chat port. Memora keeps the key out of the database and browser and disables local OpenCode when a key file is configured. Embeddings use a separate, unauthenticated endpoint.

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

## Command line

With Node.js 18 or later, launch the browser workbench using [@phodal/memora](https://www.npmjs.com/package/@phodal/memora). Open the private local URL printed in your terminal.

```sh
npx @phodal/memora web
```

Download the standalone CLI for macOS, Linux (glibc), or Windows from [GitHub Releases](https://github.com/phodal/memora/releases) and put the executable on your PATH. Each platform supports x64 and ARM64.

To build from source, use stable Rust with edition 2024 support and a C compiler.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

### Use your own project

```sh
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
| Find messages in imported conversations | `memora sessions "release" --agent codex` |
| Inspect nearby and closing messages using a result’s `occurrence` | `memora session 42 --before 3 --after 4` |
| Explain matches for a task, file and symbol | `memora recall "adjust review" --file src/mcp.rs --symbol Recall --trace` |
| Inspect a record and its evidence | `memora explain 42` |
| Combine two observations into a proposal | `memora distill "Run tests before release" 42 57` |
| Preview approved context within a UTF-8 byte budget | `memora recall "prepare release" --budget 4096` |

**Library → Session history (资料库 → 历史会话)** searches imported messages in the current project, including pending records. Repeated text has a separate occurrence in each conversation. Run `memora embed --history` to add local semantic matches. History search is local only. MCP recall accepts optional `files` and `symbols` to match approved memory text without opening those files.

The CLI defaults to the current directory for project commands. Use `--db` before the subcommand to select another private database.

### Look up code and past decisions

See the [code indexing and retrieval architecture](crates/code/README.md) for worktree reuse, device routing, optional local translation and the experimental `code --refine` mode.

The desktop and web workbenches automatically index tracked Rust, JavaScript, TypeScript, JSX, TSX and Python files when you open a Git project. Unsaved editor buffers and untracked files are outside the index. Saved edits are included. Memora excludes even force-added files matching Git ignore rules, including nested `.gitignore`, `.git/info/exclude` and global exclusions. The last project opened is checked about every two seconds. Keep the database private as it contains source excerpts.

Run `memora code "AppChatScope"` during the initial build to get exact lines marked `literal_only: true` and `kind: "text"`. Once the structural index is committed, queries return definitions, passages and call links. Both stages work without a model.

Start `Qwen3-Embedding-0.6B-Q8_0` in **本地模型** on the default embedding port `18885`. Enable startup for that model to resume automatically. Memora first embeds symbol and module summaries. Hybrid queries request missing body vectors for the passages displayed in the first eight hits. Later searches can use these vectors. The sidebar separates semantic coverage from the number of embedded bodies. `--lexical` skips both inference and body requests.

In the Web workbench, **查找代码** searches the active project. During the initial build semantic ranking is weighted by current symbol coverage. Workbench code search and the optional MCP code tool reuse a project-specific matrix of up to 256 MiB of vector data. Use `MEMORA_INDEX_MATRIX=0` to stream from SQLite. A one-shot CLI streams by default.

Compatible Apple Silicon systems use Metal batches and up to six CPU threads in a helper process for large backlogs. Set `MEMORA_INDEX_CPU_THREADS=0` to disable helper inference. Only processes started by Memora receive automatic indexing requests. Interactive work takes priority between batches. Linked Git worktrees using the same private database share vectors for identical weights, representations and model inputs while retaining their own paths and line numbers. Independent clones have separate caches. See the [Pero cold-start and retrieval benchmark](eval/indexing/README.md).

With the workbench closed, run `memora code-index` in the Git project after edits. Use `memora code "ContextEngine::simulate"` to locate a definition, its best matching chunk and likely callers and callees. Results include line ranges for both the definition and the chunk. Search combines definition and chunk matches, code expressions, file names and optional vectors. An explicit relative path such as `memora code "refresh in crates/code/src/lib.rs"` narrows the ranking. By default, one hop along calls and reverse imports can lift likely consumers, including type and callback references. Use `--no-expand` to disable both ranking adjustments while keeping call links. See the [cross-repository recall evaluation](eval/recall/README.md). After `memora scan`, try `memora code "why did selection lose items across pages" --history` to include local messages and source references. This can include unreviewed material. By default MCP exposes only the memory tools. Start `memora --project . mcp --code` to allow this client to call `code.search` for source excerpts in this project. The client may forward them to its model provider. No conversation history is returned by that tool.

To try expanded module retrieval after the workbench index is ready, run `memora code "where is the origin of a draft checked" --modules --limit 12`. Each hit can include an extractive `purpose` summary. The query reuses its embedding to find relevant files and directories, then adds terms supported by matching definitions. Use `--modules --lexical` for the lexical signals alone. This expansion is opt-in because it reduced first-file accuracy in the [Pero and Entrix evaluation](eval/modules/README.md).

To explicitly embed every body, run `memora code-index --embed`. This uses the separate full indexing path. Session vectors still require `memora embed --history`. After upgrading, reopen the project or rerun `code-index` to refresh the index.

For a behavior question, try `memora code "Where does the app recover an interrupted update?" --rerank`. This sends the question and up to eight local code excerpts to the configured loopback chat model. It can promote one existing result and leaves the others in order. It adds a model round trip, so it is off by default and conflicts with `--lexical`. If the model is unavailable, results keep their initial order. See the [code-only reranking evaluation](eval/rerank/README.md).

Use `memora code "Where does the app recover an interrupted update?" --rerank=auto` to skip the chat call when the first hit has a clear embedding lead and no competing implementation with the same name. A skip returns `rerank.status = "confident"` with the cosine gap. Both modes use the same configured local chat model. See the [small-model and cross-repository evaluation](eval/cost/README.md).

Experimental `--rerank=laya` scores the first 12 symbols with a local R2 server. `--rerank=gar` can score one more batch of call graph neighbors. Both reduced top-1 accuracy on Pero and remain opt-in. See [setup](tools/laya/README.md) and [bilingual results](eval/decision/README.md).

Run `memora code-deps src/main.rs` with a project-relative file path to inspect resolved local imports and their reverse dependencies. Each binding includes the source line, local alias and target file. Reindex after module moves or changes to imports. Resolution is syntax-based and can miss dynamic imports and package aliases.

### Build the macOS app from source

The desktop app draws the workbench natively with GPUI, using the same copy, layout, and loopback API as the browser, and keeps Pero's native ChatPanel. Building it from source requires Node.js and local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit). The CLI and browser build independently.

From the Memora checkout, point the build script at the matching revisions.

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run --locked
```

Tested with Pero `bab5d833` and GPUI Kit `e97fe438` (0.11.0). The wrapper applies Pero's patches to a build copy. The native panel supports local agents only. Switching projects resets native conversations. Browser conversations are separate.

## Contributing

Use synthetic fixtures for issues, tests, and screenshots. Include the command you ran, the expected result, and the result you observed. Avoid attaching real transcripts, workbench URLs, or database files.

Run these checks from the repository root with Rust and Python 3 installed.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

After building, run `python3 scripts/bench_context.py` to import 20,000 synthetic messages in a temporary directory and time history search and navigation. The script reports the median of five warmed CLI runs, including process startup.

For browser regression tests, install Playwright 1.57.0 and its Chromium browser, then run `node scripts/check_workbench.cjs`. The CI workflow installs both in a temporary directory.

More documentation in Chinese · [Architecture and source formats](docs/architecture.md) · [Reference projects](docs/references.md).

## License

Memora is distributed under the [MIT License](LICENSE).
