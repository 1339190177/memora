# memora-harness

`memora-harness` owns ACP process transport, installed-agent discovery, chat session orchestration, ACP server hosting, and chat-dock presentation state.

It is an L2 crate beside `memora-runtime`. `memora-runtime` enables it through the `workbench` or `acp` feature. `--no-default-features`, `mcp`, and `cli` builds do not pull `agent-client-protocol` or this crate.

## Modules

| Module | Responsibility |
| --- | --- |
| [`acp`](src/acp.rs) | ACP Client session loop, streamed updates, cancel, and permission denial |
| [`agents`](src/agents.rs) | Discover installed ACP commands and launch a selected provider |
| [`chat`](src/chat.rs) | Per-project conversation state, ask/stop/configure/save/restore |
| [`client`](src/client.rs) | Blocking ACP client used to launch stdio agents, including `memora acp` |
| [`server`](src/server.rs) | ACP Server stdio transport, session lifecycle, streamed `session/update`, and cancel |
| [`dock`](src/dock.rs) | Minimized, composer, popup, side panel, and fullscreen transitions |

The crate does not depend on `memora-runtime` or `memora-code`. Local inference and model catalog lookup enter through [`chat::LocalHost`]. Memory attachments are assembled by the host and passed in as [`chat::Attachment`]. ACP servers route `initialize`, `session/new`, `session/prompt`, recall, streaming, and cancel through [`server::ServerHost`].

`memora-runtime` implements `ServerHost` with a project-scoped `MemoraService` and re-exports [`dock`](src/dock.rs) as `chat_dock`. `memora acp` serves that host over stdio. When no local chat model is running, the host returns deterministic structured memory, code, and graph context.
