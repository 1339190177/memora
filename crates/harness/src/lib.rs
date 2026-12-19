//! ACP process transport, external-agent discovery, chat sessions, and dock state.
//!
//! `memora-harness` is the L2 foundation for ACP Client/Server work and a future
//! Agent Work Loop. It does not depend on `memora-runtime` or `memora-code`.
//! Hosts inject local inference through [`chat::LocalHost`] and assemble memory
//! attachments before calling [`chat::Chat`].

pub mod acp;
pub mod agents;
pub mod chat;
pub mod dock;

pub use agents::{Provider, discover};
pub use chat::{Action, Attachment, Chat, Conversation, LocalHost, Scope, Turn};
pub use dock::{ChatDock, ChatDockEvent, ChatDockView, DockFit};
