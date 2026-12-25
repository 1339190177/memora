<p align="center">
  <img src="web/memora.svg" width="88" alt="Memora">
</p>

<h1 align="center">Memora</h1>

<p align="center">A local-first context engine for coding agents.</p>

<p align="center">
  <a href="https://github.com/phodal/memora/actions/workflows/ci.yml"><img src="https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  ·
  <a href="https://github.com/the-shop/mitnc/blob/v1.1/LICENSE"><img src="https://img.shields.io/badge/License-MITNC--1.1-red.svg" alt="License: MITNC-1.1"></a>
  ·
  <a href="https://github.com/phodal/memora/releases">Releases</a>
  ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

Give Memora a task and a token budget. It follows code relationships across files and brings together the relevant implementation, tests, docs, recent Git commits and approved project decisions. Agents can check each result against source lines, commit hashes or memory IDs.

Retrieval runs locally through the CLI or MCP. You can start with a Git checkout alone, then use the browser workbench or macOS app to turn project rules and past coding sessions into reviewed project memory.

**TypeScript** · [Query your workspace and a GitHub PR together](sdk/context/README.md) with [one native engine for your platform](sdk/README.md).

## Context Engine

**Can previewing a pending memory change what an agent receives?** Run this from the root of the Memora checkout. It uses the current branch’s Rust sources and needs no model or imported sessions. The v0.0.2 release predates `task-context`.

```sh
cargo run --locked -- task-context "ContextEngine::simulate preview tests" --lexical --budget-tokens 4096
```

Look for two pieces of evidence in the JSON. The [implementation](crates/context/src/lib.rs) computes the actual result before building the preview. The [test](tests/context.rs) checks that the preview includes the pending record while the agent still receives only the approved one.

Memora infers intent from English or Chinese keywords. Use `--intent` to control how it allocates the budget.

| Question | Intent | Evidence given priority |
| --- | --- | --- |
| What does this code do? | `what` | Current definitions, callers, tests and documentation |
| Why did it change? | `why` | Recent commits, changes to symbols and any rationale in the commit message |
| What rules should a change follow? | `should` | Approved project decisions and constraints |

The token or byte budget covers the entire JSON result, including metadata. Check `omitted_lines` and `omitted` to see what didn't fit. For MCP, start `memora mcp --code --pin-tool code.task`, then use `code.task` to gather evidence and `code.read` to read a source range by handle in the same session.

On a [fixed bilingual regression set](eval/evidence/budget/task/README.md), Memora returned every required source line in the first response for **100 of 150 queries at 4,096 tokens** and **119 of 150 at 8,192 tokens**. These figures measure evidence coverage on the cases used for tuning. See [task context and budgets](docs/task-context.md) for details.

## Contents

- [Context Engine](#context-engine)
- [Project memory](#project-memory)
- [Quick start](#quick-start)
- [Installation](#installation)
- [Workbench](#workbench)
- [MCP integration](#mcp-integration)
- [CLI reference](#cli-reference)
- [Markdown and code graph](#markdown-and-code-graph)
- [Code search](#code-search)
- [Code search benchmarks (中文)](docs/code-search-benchmarks.md)
- [Local models](#local-models)
- [Architecture](#architecture)
- [Privacy](#privacy)
- [Development](#development)

## Project memory

Memora stores project rules and coding sessions in local SQLite. Only approved memories for the selected project enter agent recall.

1. **Import** rules and supported local sessions with `discover` and `scan`.
2. **Review** the imported evidence in the workbench or CLI. Approve, reject, revoke or reopen records. Distilled summaries and model-generated proposals remain pending until you decide.
3. **Recall** approved context through `memory.recall` or the CLI. Pending, rejected, revoked, superseded and expired records are excluded. Review state stays separate from working-tree applicability: default recall withholds approved memories whose code anchors are stale, and reports `current`, `uncertain`, `stale`, or `unchecked` for each delivered or withheld record.

```mermaid
flowchart LR
    A[Project rules and agent sessions] -->|discover / scan| B[(SQLite database)]
    B --> C[Review in workbench or CLI]
    D[Agent proposals via MCP] -->|pending| C
    C -->|approve| B
    B -->|approved context| E[MCP clients]
```

## Quick start

Requirements are stable Rust with edition 2024 support and a C compiler.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

Try the complete import, review and recall flow without a model.

```sh
mkdir demo && cd demo
echo 'Run cargo test before release.' > AGENTS.md

memora discover
memora scan
memora inbox --limit 5
memora recall "prepare release"

memora distill "Run cargo test before release" 1
memora review 2 approve
memora recall "prepare release"
```

The final command returns the approved summary. Use `memora explain 2` to inspect its evidence and audit trail.

## Installation

| Method | Platforms | Notes |
| --- | --- | --- |
| Source build | macOS, Linux, Windows | The quickest way to use the current branch |
| [GitHub Releases](https://github.com/phodal/memora/releases) | macOS, Linux, Windows | Standalone CLI archives for x64 and ARM64 |
| [`@phodal/memora`](https://www.npmjs.com/package/@phodal/memora) | macOS, Linux, Windows | Requires Node.js 18 or later. Run `npx @phodal/memora web` |
| macOS app | macOS Apple silicon and Intel | Download `Memora.app` from the release assets |

The latest tagged release is **v0.0.2**. Features added after that release are available from a source build.

## Workbench

> **Product tour**
> Open the [offline HTML tour](docs/demo.html) locally, or [download it from GitHub](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html). It is a read-only demo and does not need a model, server or database.

Start the browser workbench with:

```sh
memora web
```

Open the private local URL printed by the command and choose **打开文件夹**. Registering a folder and importing its records are separate actions. The interface is in Simplified Chinese.

| View | Purpose |
| --- | --- |
| 全局记忆 | Browse projects, search the database and revisit pinned summaries |
| 项目记忆 | Review suggestions, resolve conflicts and inspect the timeline |
| 资料库 | Filter by source or type, inspect evidence and create proposals |
| 上下文 | Preview the context that a task would receive within a byte budget |
| 问 Memora | Ask a local agent question and turn a cited answer into a proposal |

Opening a Git project also starts local indexing of tracked source files. Import session history with **导入项目记录**. If a trusted local chat model is available, **开始整理** proposes summaries and keeps conflicts separate for review.

Sync is disabled by default. In **项目记忆 → 同步与接入**, choose a 1, 5, 15 or 60 minute interval. Sync imports changes while Memora is running. **有变化时自动整理** also queues model review. Suggestions remain pending until you approve them.

The workbench can create project configuration for Codex, Claude Code or Cursor. Existing configuration files are never overwritten.

## MCP integration

### Code graph plugin for Codex and Cursor

The [Memora plugin](plugins/memora) bundles the [memora-graph skill](plugins/memora/skills/memora-graph/SKILL.md) and a local `mcp --code-only` server. Its three tools return definitions, search results and source excerpts. The skill uses the CLI for callers, test relationships and revision comparisons. Index data stays on disk. Your agent may send retrieved source to its model provider.

For cross-file questions, the skill links to [query patterns](plugins/memora/skills/memora-graph/references/query-patterns.md), [architecture](plugins/memora/skills/memora-graph/references/architecture-analysis.md), [impact](plugins/memora/skills/memora-graph/references/change-impact.md) and [revision analysis](plugins/memora/skills/memora-graph/references/revision-analysis.md). For [counterfactual checks](plugins/memora/skills/memora-graph/references/counterfactual-verification.md), it traces when a test captures the result and checks whether the proposed change would alter that value.

Build from this checkout or use a compatible `memora` on your agent's PATH. Run the install commands from the Memora repository.

```sh
cargo build --locked --release --bin memora
export PATH="$PWD/target/release:$PATH"
export MEMORA_AGENT="$PWD/scripts/memora_agent.py"
codex plugin marketplace add "$PWD"
codex plugin add memora@memora-local
```

Run `memora code-index` in the target Git root before the first query and after source changes if the workbench is not maintaining the index. An unindexed checkout can return empty, literal-only results.

Start a new Codex session in the target Git root and ask `$memora-graph Which callers and tests depend on this function?`

For Cursor Agent, skip the two Codex commands. From the target repository, run `"$MEMORA_AGENT"`. It resolves guide paths inside a temporary plugin copy and forwards arguments unchanged.

To make optional guidance available to Cursor without applying it to every request, install the [Cursor rule](plugins/memora/rules/repository-analysis.mdc) once, then ask a normal question.

```sh
"$MEMORA_AGENT" --install-rule
"$MEMORA_AGENT" --mode ask -p "Which callers would break if this API returned an empty list? Which assertions would catch it?"
```

The installer adds `.cursor/rules/memora-graph.mdc` and a snapshot of the skill and guides under `.cursor/memora/skills/memora-graph/` at the Git root. These paths stay valid across sessions. The installer stops on conflicting files. To upgrade, review and move aside the previous rule and snapshot, then rerun the installer. Remove the rule to disable automatic selection and delete the snapshot when no longer needed. For a one-off investigation, skip installation and explicitly request the memora-graph skill and MCP.

The plugin resolves the project from the server's working directory. For hosts that start elsewhere, configure the project explicitly as below.

For other hosts, the following optional instruction in the target project’s `AGENTS.md` can help the agent discover Memora.

> For questions about repository behavior across files, use the memora-graph skill and its local MCP server first. Verify decisive lines in source and tests.

### Project MCP server

Configure one stdio server per project. Use an absolute project path and give each client a distinct `--agent` label.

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

By default each new session lists three core tools plus `tool.search`. The default set is `memory.search`, `memory.recall` and `memory.store`. With `--code` the core set becomes `code.search`, `code.context` and `code.read`.

Call `tool.search` with `{"query":"handoff."}`, an exact name or keywords from the enabled catalog. A namespace prefix returns up to eight definitions per page. Natural-language queries return up to three, with optional `more_names` hints. Search a hint by exact name to load its schema. Pass `next_offset` as `offset` for more. By default, discovered tools stay listed for this connection. Changes to the visible set trigger `notifications/tools/list_changed`.

If a client caches its initial list, pin frequently used tools by exact name. For example, `memora mcp --code --pin-tool code.def --pin-tool code.impact` starts with six tools. Pins stay visible outside the discovery window. Duplicate names count once. Unknown or disabled names fail at startup. Pinning only changes visibility. Calling a pinned tool through `tool.search` still requires both an explicit grant and a search on that connection.

When the host starts a connection for a specific task, try `memora mcp --code --tool-task "code.explain" --compact-tools`. The host supplies a short hint (1–256 UTF-8 bytes). Keep secrets out of command lines. Up to three results enter the discovery window before the first list. They still require an explicit search for delegated reads.

- Repeat `--tool-group` to pin curated sets. Choose `code` (requires `--code`), `memory`, `session` (portable handoffs), or `graph` (domain knowledge plus four Markdown and code queries when `--code` is enabled). Groups and individual pins share one permanent list.
- `--compact-tools` drops the repeated schema dialect declaration and shortens discovery help. With no grants, both modes require `query` and hide the delegated inputs `call` and `arguments`. Server validation stays in place.
- Errors point to the input schema or tool discovery. Selected successful calls include read suggestions in `_meta["memora.dev/nextTools"]`. Clients decide whether to show them. Suggestions never run or load a tool.
- Task discovery can add a prerequisite when one read in the same namespace declares a matching output field and type and needs no arguments. Text-only responses do not establish this link. Use `--tool-task-tokens N` with `--tool-task` to limit extra schemas. The estimate rounds each four JSON bytes up to one token. A low cap can omit a prerequisite.
- Optional query expansion uses `--tool-expansion-cache PATH --tool-expansion-port PORT --tool-expansion-model ID`. A trusted local chat server receives one public tool definition at a time and generates ten search phrases. Add `--tool-expansion-only` for a separate cache build before starting a client. An incomplete build fails explicitly. See the [evaluation and commands](docs/mcp-toolsearch-audit.md).
- For offline BM25 with Re-Invoke phrases, use only `--tool-expansion-cache PATH --tool-expansion-model ID` after building the cache. This opens an existing SQLite file read-only. Uncached definitions use their native fields. No generation service is contacted.
- Optional `--tool-rerank-port PORT --tool-rerank-model ID` sends the search text or task hint and up to ten public candidate definitions to a trusted loopback chat model. It may return zero to three candidates. Startup verifies the model ID. A failed request or invalid selection falls back to retrieval. This adds a model call to natural-language discovery and does not grant execution rights.
- `--tool-feedback` reorders ambiguous single-page reads using recent call outcomes and consecutive repeated searches. Counters and the last query digest expire with the connection.
- Choose `--tool-profile guided` for clients needing explicit field and retry instructions, or `lean` for shorter hints. Both plan up to three reads with `--tool-task`, compact schemas and omit null object fields in selected read results. The default `standard` keeps the original response shape. [Profile evaluation](eval/toolsearch/efficiency.md)
- In `guided`, use `knowledge.query` with `memory:*` to browse approved memory sources or `memory:42` to find the node for memory 42. Pass the integer `memory_id` to `memory.explain` for contributors and the node `id` to `knowledge.inspect` for provenance.
- `--tool-history PATH` enables feedback and saves aggregate successful read transitions in a dedicated SQLite file. Use separate paths to isolate projects and clients. No query, argument or result text is saved there.
- `tool.search` uses fielded BM25 over the enabled names, public titles and descriptions, input and output metadata, and any generated phrases. Discovery includes writes. Delegation still requires an explicit grant and prior discovery. Schema dependencies are added only to task plans.
- Optional `--tool-embedding-port PORT` sends these fields and natural-language searches, including task hints, to a trusted loopback Qwen3-Embedding-0.6B-Q8_0 server. Sparse and dense recall run independently with reciprocal rank fusion. `--tool-rrf` is accepted for compatibility. Exact names and dotted prefix browsing bypass embeddings. Errors preserve lexical ordering. Hybrid searches return at most three tools without pagination. Lowering `--tool-min-cosine` from 0.70 increases recall and false positives.

If the host knows the task before the first model request, it can call `tool.search` with a short task query and then fetch `tools/list` on the same connection. This lets the model start with relevant tools without permanently pinning a whole group.

For long sessions, `memora mcp --tool-window 8` keeps the four core tools, any pins and up to eight discovered tools in `tools/list`. A successful call helps a listed tool stay visible. This preference fades as new tools are discovered. The minimum window is eight so a full page fits. Search an older tool by exact name to list it again. Enabled tools remain directly callable by name. Discovery never enables code access. Use the window with clients that refresh their list on notifications.

To delegate a read through `tool.search`, grant it at startup. For example, run `memora --project /path/to/project mcp --code --allow-tool-call code.def`. Send both requests to `tool.search` on the same connection.

1. Send `{"query":"code.def"}` and check that `callable` includes `code.def`.
2. Send `{"call":"code.def","arguments":{"symbol":"OrderFactory"}}` to get the direct handler's result. Repeat reads while the tool remains listed on this connection. If the window evicts it, search again before using `call`.

**Only grant reads that may share the approval for `tool.search`.** The client sees the outer call and can skip the target's separate approval. Omit the flag to keep discovery only. Repeat it for each allowed target. Supported names are `memory.list` and, with `--code`, `code.def`, `code.explain`, `code.neighbors` and `code.impact`. A grant covers that tool's full input schema, including supported revisions. Unsupported or disabled names fail at startup. Grants apply only to calls through `tool.search`. Direct calls still follow client policy.

The server does not scan or approve records. The available operations include the following.

| Tool | Purpose |
| --- | --- |
| `code.task`, `code.read` | With `--code`, gather task evidence within a token or byte budget and read verified source ranges |
| `memory.search`, `memory.list` | Read approved memories for the bound project |
| `memory.recall` | Assemble approved context within a UTF-8 byte budget, with applicability, withheld stale anchors, and optional drift hints |
| `memory.lifecycle`, `memory.lifecycle_sweep` | Inspect confirmed-memory health and queue drifted or stale records for review without deleting them |
| `memory.anchored`, `graph.anchored` | List approved memories and decisions anchored to a file path or symbol |
| `memory.verify` | Check evidence hashes, code loci and store integrity without changing review state |
| `memory.explain` | Show an approved memory and its contributing agent labels |
| `memory.store`, `memory.update`, `memory.supersede` | Submit proposals that stay pending until review |
| `knowledge.build` | Extract Domain IR from project docs, crates, memories and indexed symbols |
| `knowledge.query`, `knowledge.inspect`, `knowledge.expand` | Search and inspect eligible Domain IR nodes and typed paths |
| `knowledge.recall` | Assemble a task Context Pack with coverage gaps and grounding |
| `session_handoff.*` | Create, transfer, accept and resume structured session handoffs |
| `session.convert`, `session.continue` | Convert inline transcripts and continue them on local, worktree, or a portable bundle |
| `handoff.*` | Prepare, accept, read and complete WorkItem handoffs with immutable Context Packs. `handoff.context` supports cursor-based UTF-8 paging |
| `checkpoint.list`, `checkpoint.show` | Read native work checkpoints as an intent → session → change → validation → commit/PR graph |
| `checkpoint.record`, `checkpoint.correlate` | Record a proposed checkpoint or correlate commits; heuristic links stay proposed until review |
| `checkpoint.for_commit`, `checkpoint.for_pr`, `checkpoint.for_symbol` | Open the same graph from a commit SHA, pull request number, or symbol |
| `checkpoint.export` | Export a redacted evidence packet of confirmed checkpoints |
| `graph.backfill`, `graph.traverse` | Rebuild and walk persisted cross-domain edges from a symbol, file, checkpoint, or other typed node. `graph.traverse` stays inside the bound project unless `cross_repo` is set |
| `graph.build`, `graph.query`, `graph.path`, `graph.chain`, `graph.communities` | With `--code`, refresh working-tree evidence, explore multiple hops, follow directed calls, find paths and inspect communities |

## CLI reference

Run `memora --help` or `memora <command> --help` for all options.

```sh
memora discover
memora scan
memora inbox --limit 5
memora web
memora acp
```

| Task | Command |
| --- | --- |
| Serve ACP to an IDE or coding agent | `memora acp` |
| Include archived Codex sessions | `memora scan --archives` |
| Poll for changes | `memora watch --seconds 60` |
| Check imported sources | `memora sources` |
| Search local history | `memora search "release"` |
| Search imported conversations | `memora sessions "release" --agent codex` |
| Inspect a conversation occurrence | `memora session 42 --before 3 --after 4` |
| Inspect a record and its evidence | `memora explain 42` |
| Create a proposal from observations | `memora distill "Run tests before release" 42 57` |
| Approve a record | `memora review 42 approve` |
| Preview approved context | `memora recall "prepare release" --budget 4096` |
| Trace a change across code and Git history | `memora task-context "why retry_payment" --budget-tokens 4096` |
| Verify evidence hashes and store integrity | `memora verify` |
| Inspect or sweep memory lifecycle health | `memora lifecycle status` / `memora lifecycle sweep` |
| Show semantic history for a symbol | `memora code history retry_payment` |
| Rebuild the cross-domain graph | `memora graph backfill` |
| Walk two hops from a symbol | `memora graph traverse --stable-id <id> --depth 2` |
| Walk into linked registered projects | `memora graph traverse --stable-id <id> --cross-repo` |
| Find memories anchored to a file | `memora anchored --path src/retry.rs` |
| Preview [domain candidates](crates/knowledge/README.md) from indexed Rust operations | `memora knowledge discover --scope crates/memory` |
| Build Domain IR from project sources | `memora knowledge build` |
| Assemble a task Context Pack | `memora context-pack "prepare release"` |
| Hand off a cloud session to local Memora | `memora handoff pull` then `memora handoff resume <id>` |
| Continue a conversation on a worktree | `memora continue --from session.jsonl --on worktree --name review` |
| Convert a native transcript | `memora session-convert session.jsonl --to universal --portable` |
| Record a native work checkpoint | `memora checkpoint create "Add retry helper" --session sess-1 --file src/retry.rs` |
| Correlate commits with sessions | `memora checkpoint correlate --limit 32` |
| Review a proposed checkpoint | `memora checkpoint review <id> --approve` |
| Import Entire checkpoints | `memora checkpoint import-entire` or `memora checkpoint import-entire --remote origin` |
| Publish confirmed checkpoint evidence | `memora checkpoint push <id> --remote origin` |
| Pull checkpoint evidence for local review | `memora checkpoint pull <id> --remote origin` |
| Print a commit trailer | `memora checkpoint trailer <id>` |
| Install optional capture hooks | `memora checkpoint hook install` |
| Publish reviewed checkpoints after pushes to a chosen remote | `memora checkpoint hook install --publish-remote origin` |
| Export confirmed checkpoint evidence | `memora checkpoint export --format markdown` |
| Propose summaries with a local model | `memora consolidate` |
| Build the vector index | `memora embed` |

Checkpoint push and pull use a dedicated Git ref per checkpoint. Publishing requires a confirmed checkpoint and includes its confirmed commit and PR links. The evidence packet omits prompts, transcripts, and local paths. Pull preserves the remote revision and creates a proposed local checkpoint for review. Pulling the same revision again leaves the local review intact.

Automatic publication is opt-in. The hook waits in the background for the configured push URL to advertise the expected branch tip, then publishes confirmed local checkpoints linked to commits reachable from that tip. A later branch update can retry publication. Use `memora checkpoint push <id> --remote origin` to publish after a push with no branch updates or to retry directly. Background failures are written to `memora-checkpoint-push.log` in the resolved Git hooks directory. `memora checkpoint hook uninstall` removes the managed hook blocks.

## Markdown and code graph

Start with a section in a tracked document and follow its references into the implementation. Run these examples in a Memora checkout.

```sh
memora graph build --format graphify --output graph.json
memora graph query --seed 'README.md#architecture' --depth 2 --direction out
memora graph path 'README.md#architecture' 'crates/memory/src/store.rs::MemoryStore::connection' --relation REFERENCES,CALLS --weighted --html path.html
memora graph chain 'src/lib.rs::Center::open' 'crates/memory/src/store.rs::MemoryStore::connection'
memora graph communities --limit 5
```

Each command refreshes the current project's index. A path reports each edge's source file, line, resolution and confidence. Use `--with-source` to include verified source lines in an offline HTML view. Keep exports private when the project contains sensitive data. The optional local model requires explicit CLI opt-in, and its proposed relations require review. See the [graph guide and implementation plan](docs/evidence-graph.md) and [reproduction checks](eval/graph/evidence.md).

## Code search

Run `memora code setup` to install project guidance for Graph. Run `memora memory setup` to add Context Pack and memory retrieval to the same guide. Either order produces one guide under `.memora/agent-guide.md` with pointers in `AGENTS.md` and `CLAUDE.md`. Both commands share the repository mode. With `--normal`, the agent can choose its sources and reading order. Use `--strict` to require the guided workflow. Use `memora code agent-guide` or `memora memory agent-guide` to preview without writing files.

Use `memora mcp --code-only` for a fixed, read-only catalog of `code.search`, `code.def` and `code.context`. In this mode `code.context` takes only `query` and returns source directly, with up to four target files, four same-file definitions named in the query and one matching test file. The 8 KiB source budget excludes metadata. Verified files of up to 40 lines and 3 KiB can be returned whole. For larger files, a matched function can be included in full if it fits the remaining per-excerpt budget. Related definitions include up to 12 lines each. Explicit test requests also check tracked test files for anonymous assertions when no matching indexed test is available. Empty test results do not establish that no tests exist. This mode disables memory, handoff and tool discovery routes.

With `memora mcp --code`, use `code.context` to locate related files and signatures within a byte budget. Pass a returned handle to `code.read` in the same session to read verified source. See the [navigation guide](docs/code-navigation.md).

Code search indexes tracked Rust, Go, JavaScript, TypeScript, Python, Java, Kotlin, C and C++ files outside vendor directories in a Git working tree. Markdown, MDX and SQL get a separate text index with source line numbers. These documents do not generate code vectors. Go calls can be resolved within a package and through explicit imports in the same tracked Go module. Dynamic dispatch and external dependencies are not resolved.

The workbench watches for file changes and also polls every two seconds. An unambiguous identifier can return a verified definition without running the embedding model. During the initial scan, the first matching declaration may include a bounded preview even while the response is marked `literal_only`.

The CLI enables [SQLite WAL](https://www.sqlite.org/wal.html) during `code-index` so local MCP readers can keep searching during refresh. WAL persists in the database. For a database on a network filesystem, use `code-index --keep-journal-mode` from the first run to retain its original journal mode.

```sh
memora code-index
memora code "ContextEngine::simulate"
memora code-deps src/main.rs
```

`code` returns definitions, matching code and likely callers or callees with line ranges. Use `--lexical` to skip model calls, `--no-expand` to disable graph expansion, `--history` to include imported conversations and `--rerank` to opt into local reranking. `code-deps` lists resolved local imports and reverse dependencies. `memora code history <symbol>` lists chronological semantic changes for that symbol.

Build with `--features jev` for two optional CLI modes. `--rerank=bilingual` fuses the original query with an offline English translation. `--rerank=jev` can send uncertain queries, translations, file paths and code excerpts to TypeSafe. See [setup and Pero measurements](eval/decision/routing.md).


Semantic search requires a local embedding service. Re-run `code-index` after changing source or upgrading the index format. See the [code index guide](crates/code/README.md) and [evaluation notes](eval/README.md).

The [code search benchmark report (中文)](docs/code-search-benchmarks.md) tracks ranking quality, multi-file coverage and latency across versions. It separates regression results from blind tests.

The [Pero indexing retrospective](docs/pero-indexing-retrospective.md) compares cold starts, CPU/GPU scheduling, worktree reuse, retrieval quality and latency.

## Local models

Manual review, full-text search and keyword recall work without inference. Optional loopback services add consolidation, embeddings and reranking.

| Default port | Service | Used for |
| --- | --- | --- |
| `18884` | Chat | Suggestions, consolidation and project chat |
| `18885` | Qwen3 embeddings | Vector indexing and semantic retrieval |
| `18886` | BGE reranking | Selecting the best results from a candidate pool |
| `18887` | Laya Code R2 | Optional local code reranking |

These defaults can be changed in the workbench model settings and are stored with the shared database. Memora-started `llama-server` processes bind the saved chat, embedding and rerank ports. Automatic consolidation and code indexing use those Memora-started services. A custom embedding port with no Memora-started embedding process remains available for manual tasks.

Memora does not download model weights. Configure trusted local `llama-server` instances in the workbench or with environment variables. For an authenticated local server such as oMLX, set `MEMORA_CHAT_KEY_FILE` and `MEMORA_CHAT_KEY_PORT` before launching Memora.

## Architecture

The workspace is a four-layer stack. Dependencies point downward only.

| Layer | Crates | Responsibility |
| --- | --- | --- |
| L0 Foundation | [`memora-storage`](crates/storage), [`memora-model`](crates/model) | Shared SQLite access and local model clients |
| L1 Domain engines | [`memora-memory`](crates/memory), [`memora-code`](crates/code), [`memora-decision`](crates/decision), [`memora-knowledge`](crates/knowledge), [`memora-context`](crates/context), [`memora-handoff`](crates/handoff), [`memora-session`](crates/session) | Import and review, code index and search, decision rules, Domain IR, retrieval and byte-budget packing, structured session handoff, universal session JSONL |
| L2 Application runtime | [`memora-runtime`](crates/runtime) | `MemoraService` plus workbench orchestration |
| L3 Host adapters | [`memora`](src/lib.rs), [`desktop/`](desktop) | CLI, MCP, Web HTTP, and the native desktop app |

`memora-code` does not depend on `memora-memory`. The root crate keeps the `Center` compatibility facade and opens projects through `MemoraService`.

- [`memora-storage`](crates/storage) and [`memora-model`](crates/model) provide shared SQLite access and local model clients.
- [`memora-memory`](crates/memory) stores imported evidence, proposals and review history in SQLite.
- [`memora-code`](crates/code) builds a local source index and resolves code relationships. It does not depend on `memora-memory`.
- [`memora-knowledge`](crates/knowledge) stores Domain IR nodes and typed relations with provenance and review state.
- [`memora-context`](crates/context) ranks approved memories, explains selections and assembles Context Packs with domain knowledge and code references.
- [`memora-handoff`](crates/handoff) stores structured session handoffs, native work checkpoints, and portable envelopes through Git refs.
- [`memora-session`](crates/session) converts Claude Code, Codex, Cursor, Pi, Omnigent and Orca transcripts into `memora.session/v1`. See [session JSONL](docs/session-jsonl.md).
- [`memora-harness`](crates/harness) owns ACP transport, agent discovery, chat sessions, and dock state. `memora-runtime` enables it with the `workbench` or `acp` feature. `memora acp` serves project memory and code-graph context over stdio ACP.
- [`memora-runtime`](crates/runtime) owns `MemoraService`, [task context assembly](crates/runtime/src/task.rs) and workbench orchestration.
- [`src/lib.rs`](src/lib.rs) keeps the `Center` facade. CLI, MCP, the web adapter and the desktop app call `MemoraService`.
- [`desktop/`](desktop) is a separate workspace. The native UI dispatches workbench commands in-process through [`desktop/src/studio/client.rs`](desktop/src/studio/client.rs). Opening the current session in a browser still starts the loopback HTTP adapter on the same runtime handle.

Rust hosts can depend on `memora` with `--no-default-features` and bind a project with `Center::open` or `MemoraService::open`. See [architecture and source formats](docs/architecture.md), [reference projects](docs/references.md) and [evaluation results](eval/README.md) for deeper details.

## Privacy

- The default database is `~/.local/share/memora/center.sqlite3`. It contains local history, paths, saved conversations, indexes and model caches.
- The workbench URL contains a temporary key with access to the selected database. Stop Memora to invalidate it.
- MCP clients can forward approved text to their model providers. Review connected clients and local proxy settings before use.
- Revoking a memory changes future recall and preserves its history and audit record.

## Development

Build the CLI and run the checks used by CI.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_code_modules.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

The native macOS app additionally needs local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit).

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run --locked
```

For browser regression tests, install Playwright 1.57.0 and Chromium, then run `node scripts/check_workbench.cjs`.

Windows CI compiles the workspace and smoke-tests the release CLI.

## License

Memora is licensed under the [MIT + No Capture License (MITNC-1.1)](LICENSE), a Source-Available license. The [generated query tables](crates/code/data/QUERY-GRAMMAR.md) use CC BY-SA 4.0. The bundled LICENSE includes attribution for the embedded data.
