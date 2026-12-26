<p align="center">
  <img src="web/memora.svg" width="72" alt="Memora">
</p>

<h1 align="center">Memora</h1>

<p align="center"><b>A local-first context engine for coding agents.</b></p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#from-a-question-to-a-project-rule">Walkthrough</a> ·
  <a href="#context-engine">Context Engine</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#connect-your-agent">Integrations</a> ·
  <a href="docs/guide.md">Guide</a> ·
  <a href="https://github.com/phodal/memora/releases">Releases</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

Give Memora a task and a token budget. It finds relevant code, tests, commits and approved project decisions, each with a reference your agent can check. You choose which lessons from past sessions to keep.

[![Memora selects evidence from a Git checkout and reviewed project memory for a coding agent.](docs/assets/memora-overview.svg)](docs/assets/memora-overview.svg)

## Quick start

Build from source with Git, stable Rust (edition 2024) and a C compiler. The walkthrough runs without a model or session history.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

[Other installation options](docs/guide.md#installation) · [Offline workbench tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html)

## From a question to a project rule

### 1. Find the code

**Can my agent see a memory I’m only previewing?** Search Memora’s own checkout for the code and tests. Run the example in one shell using a temporary database (macOS or Linux).

```sh
db=$(mktemp)
memora --db "$db" task-context "ContextEngine::simulate preview tests" \
  --lexical --budget-tokens 4096
```

[![Two excerpts from the query show where Memora computes the actual result and which test checks that pending memory stays in the preview.](docs/assets/memora-evidence.svg)](docs/assets/memora-evidence.svg)

### 2. Verify that the preview stays local

The [implementation](crates/context/src/lib.rs) computes the agent’s result first. Run the [regression test](tests/context.rs) to check that adding a pending record to the preview leaves that result unchanged.

```sh
cargo test --locked --test context
```

### 3. Leave a rule for the next change

Propose the test command as a project rule. The first recall returns `"selected": []` while the rule awaits review.

```sh
memora --db "$db" store "When changing recall, run cargo test --test context." --kind procedural
memora --db "$db" recall "changing recall"
```

To try the [workbench](docs/guide.md#workbench) preview shown below, run `memora --db "$db" --project "$PWD" web`. Open **上下文**, enter `changing recall`, click **模拟召回** and select **试算**. Stop the server with Ctrl+C when done.

[![The workbench can preview a pending rule locally. Agent recall returns no records before approval and the test command after approval.](docs/assets/memora-review.svg)](docs/assets/memora-review.svg)

### 4. Recall the approved rule

Check that `#1` is your proposal, approve it, then repeat the query. This time you’ll see `"selected": [1]` and the test command.

```sh
memora --db "$db" inbox
memora --db "$db" review 1 approve
memora --db "$db" recall "changing recall"
```

## Context Engine

**Why does the third BM25 match win?** Follow one query through exact symbol matching, a verified call, reciprocal rank fusion and greedy block selection. Then see how a 0/1 knapsack fills the last 61 tokens.

[![Memora ranks 489 symbol candidates, combines two file rankings and packs 282 source lines into a 4,090-token response.](docs/assets/memora-algorithm.svg)](docs/assets/memora-algorithm.svg)

[Walk through the calculations](docs/guide.md#context-engine) · [Download the interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [Compare task intents](docs/guide.md#compare-intent-and-budget)

### Vector recall and reranking

**How does a definition ranked 34th finish first?** Follow `Context::trial` through two BM25 lists, Qwen3 vector recall, score calibration and a final BGE comparison.

[![65 lexical and 352 vector matches yield 355 distinct symbols. Context::trial ranks fourth by score, third on the shortlist and first after reranking.](docs/assets/memora-fusion.svg)](docs/assets/memora-fusion.svg)

[Inspect all eight candidates offline](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html) · [Check the formulas and reproduce the run](docs/guide.md#vector-recall-and-reranking) · [See how bilingual results merge](docs/guide.md#bilingual-file-fusion)

## Architecture

[Hosts](src/lib.rs) open a project through `MemoraService::open`. The [code index](crates/code) works independently of [project memory](crates/memory), so a Git checkout is enough to start. The [runtime](crates/runtime/src/task.rs) ranks evidence for the task and fits the entire JSON response into the budget.

[![Four layers connect CLI, MCP, ACP, web and desktop to the project runtime, domain engines, SQLite and optional local models.](docs/assets/memora-architecture.svg)](docs/assets/memora-architecture.svg)

Memora checks whether an approved rule still applies. By default, recall withholds rules whose code references have gone stale.

[Crate map](docs/guide.md#architecture) · [Design notes (中文)](docs/architecture.md) · [Trace this section into the code](docs/evidence-graph.md) · [Evaluations](eval/README.md)

## Connect your agent

| Start with | First step |
| --- | --- |
| [Codex or Cursor](docs/guide.md#code-graph-plugin-for-codex-and-cursor) | Install the graph plugin to follow callers and tests with read-only code tools. |
| [MCP](docs/guide.md#project-mcp-server) | Run `memora mcp --code --pin-tool code.task` in your project. Use `code.task` to find evidence and `code.read` to verify it in the same session. |
| [TypeScript](sdk/context/README.md) | Query a local workspace alongside a GitHub pull request. |

The local database can contain source code and conversations. Keep the workbench URL private. Connected agents may forward retrieved text to their model providers. [Privacy](docs/guide.md#privacy)

[CLI reference](docs/guide.md#cli-reference) · [Development](docs/guide.md#development) · [CI](https://github.com/phodal/memora/actions/workflows/ci.yml) · [MIT + No Capture License (MITNC-1.1, source-available)](LICENSE) · [Query data (CC BY-SA 4.0)](crates/code/data/QUERY-GRAMMAR.md)
