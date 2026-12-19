//! Local, project-bound memory. Time is supplied by the caller in Unix seconds.
pub use memora_context::{Context, ContextEngine, ContextRequest, RecallTrace, session};
#[cfg(feature = "web")]
use memora_context::{rerank, retrieval};
#[cfg(feature = "web")]
use memora_memory::models;
pub use memora_memory::{Inventory, MemoryStore, Scan, Source, domain::*};
#[cfg(feature = "web")]
use memora_memory::{domain, store};
#[cfg(feature = "local-model")]
pub use memora_memory::{embedding, reflection};
#[cfg(feature = "local-model")]
pub use memora_model as model;
pub use memora_runtime::{self as runtime, MemoraService};
pub use memora_storage as storage;
use std::path::Path;

/// Compatibility facade for existing hosts. Both crates use the same connection.
pub struct Center(MemoryStore);

impl std::ops::Deref for Center {
    type Target = MemoryStore;
    fn deref(&self) -> &MemoryStore {
        &self.0
    }
}
impl std::ops::DerefMut for Center {
    fn deref_mut(&mut self) -> &mut MemoryStore {
        &mut self.0
    }
}
impl Center {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> anyhow::Result<Self> {
        Ok(Self(MemoryStore::open(path, project)?))
    }
    pub fn engine(&self) -> ContextEngine<'_> {
        ContextEngine::for_store(self)
    }
    pub fn context(&self, request: &ContextRequest, now: i64) -> anyhow::Result<Context> {
        self.engine().recall(request, now)
    }
    pub fn recall(&self, task: &str, budget: usize, now: i64) -> anyhow::Result<Context> {
        self.context(&ContextRequest::new(task, budget), now)
    }
}

#[cfg(feature = "web")]
pub mod web;

/// Shared default for CLI and desktop. Keep personal databases out of the checkout.
pub fn default_database(home: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let dir = home.join(".local/share/memora");
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    Ok(dir.join("center.sqlite3"))
}

#[cfg(feature = "cli")]
pub mod mcp;

#[cfg(feature = "code")]
pub use memora_context::code;
