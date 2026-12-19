//! Project-scoped storage, import, review and optional local indexing. No UI or agent runtime.
mod collect;
pub mod domain;
pub mod store;
pub use collect::{Inventory, Scan, Source};
pub use domain::*;
pub use store::MemoryStore;
#[cfg(feature = "local-model")]
pub mod embedding;
#[cfg(feature = "local-model")]
pub mod models;
#[cfg(feature = "local-model")]
pub mod reflection;
#[cfg(feature = "local-model")]
pub use memora_model;
