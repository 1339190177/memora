//! L2 application runtime: sync, indexing, model workers, ACP chat, and connect.

mod agents;
mod chat;
pub mod chat_dock;
mod connect;
mod context;
mod indexing;
mod library;
pub mod models;
pub mod native;
mod sync;
mod workbench;

pub use workbench::{Command, Workbench};

#[cfg(test)]
mod navigation_tests;

use anyhow::Result;
use memora_context::{Context, ContextEngine, ContextRequest};
use memora_memory::MemoryStore;
use std::path::Path;

/// Unified host entry. CLI, MCP, Web, and Desktop will call this in later phases.
pub struct MemoraService {
    store: MemoryStore,
}

impl MemoraService {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            store: MemoryStore::open(path, project)?,
        })
    }

    pub fn from_store(store: MemoryStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &MemoryStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }

    pub fn into_store(self) -> MemoryStore {
        self.store
    }

    pub fn engine(&self) -> ContextEngine<'_> {
        ContextEngine::for_store(&self.store)
    }

    pub fn recall(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.engine().recall(request, now)
    }
}

/// Re-export the L0 crates so hosts can depend on runtime alone later.
pub use memora_model as model;
pub use memora_storage as storage;

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, Proposal};

    #[test]
    fn service_opens_a_project_and_recalls_approved_memory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut service = MemoraService::open(":memory:", dir.path())?;
        let id = service.store_mut().propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep the runtime boundary thin".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        service
            .store_mut()
            .review(id, memora_memory::Review::Approve, "local", 2)?;
        let context = service.recall(&ContextRequest::new("runtime boundary", 4096), 3)?;
        assert!(context.text.contains("runtime boundary") || context.selected.contains(&id));
        assert_eq!(
            service.store().project(),
            dir.path().canonicalize()?.to_str().unwrap()
        );
        let _ = storage::unix_now();
        let _ = model::client(1);
        Ok(())
    }
}
