# memora-harness

`memora-harness` owns ACP process transport, installed-agent discovery, chat session orchestration, and chat-dock presentation state.

It is an L2 crate beside `memora-runtime`. `memora-runtime` enables it only through the `workbench` feature. `--no-default-features`, `mcp`, and `cli` builds do not pull `agent-client-protocol` or this crate.

## Modules

| Module | Responsibility |
| --- | --- |
| [`acp`](src/acp.rs) | ACP Client session loop, streamed updates, cancel, and permission denial |
| [`agents`](src/agents.rs) | Discover installed ACP commands and launch a selected provider |
| [`chat`](src/chat.rs) | Per-project conversation state, ask/stop/configure/save/restore |
| [`dock`](src/dock.rs) | Minimized, composer, popup, side panel, and fullscreen transitions |

The crate does not depend on `memora-runtime` or `memora-code`. Local inference and model catalog lookup enter through [`chat::LocalHost`]. Memory attachments are assembled by the host and passed in as [`chat::Attachment`].

`memora-runtime` re-exports [`dock`](src/dock.rs) as `chat_dock` and keeps `Workbench`, `WorkbenchHandle`, native sessions, and the web adapter on the same command JSON.
