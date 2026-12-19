//! L2 application runtime: project-bound service facade plus optional workbench orchestration.
//!
//! Host adapters (CLI, MCP, Web HTTP, Desktop) open a [`MemoraService`] and call
//! through it. Enable the `workbench` feature for sync, indexing, model workers,
//! ACP chat, connect, [`Workbench`] command dispatch, and [`WorkbenchHandle`].

#[cfg(feature = "workbench")]
mod agents;
#[cfg(feature = "workbench")]
mod chat;
#[cfg(feature = "workbench")]
pub mod chat_dock;
#[cfg(feature = "workbench")]
mod connect;
#[cfg(feature = "workbench")]
mod context;
#[cfg(feature = "code")]
mod discovery;
#[cfg(feature = "workbench")]
mod host;
#[cfg(feature = "workbench")]
mod indexing;
#[cfg(feature = "workbench")]
mod library;
#[cfg(feature = "workbench")]
pub mod models;
#[cfg(feature = "workbench")]
pub mod native;
#[cfg(feature = "workbench")]
mod sync;
#[cfg(feature = "workbench")]
mod workbench;

#[cfg(feature = "workbench")]
pub use host::WorkbenchHandle;
#[cfg(feature = "cli-translation")]
pub use indexing::translate::CliTranslation;
#[cfg(feature = "workbench")]
pub use workbench::{Command, Workbench};

#[cfg(all(test, feature = "workbench"))]
mod navigation_tests;

mod context_pack;
mod handoff_ops;
mod work_ops;

use anyhow::Result;
use memora_context::{Context, ContextEngine, ContextPack, ContextRequest, PackRequest};
use memora_knowledge::{BuildReport, KnowledgeStore, QueryMode, ReviewAction};
use memora_memory::MemoryStore;
use std::ops::{Deref, DerefMut};
use std::path::Path;

pub use handoff_ops::{ResumeContextPack, ResumePack, TransferReport};

/// Unified host entry for a project-bound memory store and context engine.
///
/// CLI, MCP, Web, and Desktop open this type (or the compatible `Center` facade
/// re-exported by the root `memora` crate) instead of wiring `MemoryStore` themselves.
pub struct MemoraService {
    store: MemoryStore,
}

impl Deref for MemoraService {
    type Target = MemoryStore;
    fn deref(&self) -> &MemoryStore {
        &self.store
    }
}

impl DerefMut for MemoraService {
    fn deref_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }
}

impl MemoraService {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        let store = MemoryStore::open(path, project)?;
        memora_knowledge::ensure_schema(store.connection())?;
        Ok(Self { store })
    }

    pub fn from_store(store: MemoryStore) -> Self {
        let _ = memora_knowledge::ensure_schema(store.connection());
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

    pub fn context(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.engine().recall(request, now)
    }

    pub fn recall(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.context(request, now)
    }

    pub fn knowledge(&self) -> Result<KnowledgeStore<'_>> {
        KnowledgeStore::new(self.store.connection(), self.store.project())
    }

    #[cfg(feature = "code")]
    fn refresh_knowledge_index(&self) -> Result<()> {
        if let Some(tree) = memora_context::code::TrackedTree::discover(self.store.project())? {
            self.engine()
                .code_index()
                .refresh_tree(&tree, |_, _| Ok(()))?;
        }
        Ok(())
    }

    pub fn knowledge_build(&self, now: i64) -> Result<BuildReport> {
        #[cfg(feature = "code")]
        self.refresh_knowledge_index()?;
        memora_knowledge::build(&self.knowledge()?, now)
    }

    pub fn knowledge_query(
        &self,
        query: &str,
        include_candidates: bool,
        limit: usize,
        now: i64,
    ) -> Result<Vec<memora_knowledge::Node>> {
        self.knowledge()?
            .search(query, include_candidates, limit, now)
    }

    pub fn knowledge_inspect(&self, id: &str, now: i64) -> Result<memora_knowledge::Inspection> {
        self.knowledge()?.inspect(id, now)
    }

    pub fn knowledge_review(
        &self,
        id: &str,
        action: ReviewAction,
        actor: &str,
        now: i64,
    ) -> Result<memora_knowledge::ReviewState> {
        self.knowledge()?.review(id, action, actor, now)
    }

    pub fn context_pack(&self, request: &PackRequest, now: i64) -> Result<ContextPack> {
        self.engine().context_pack(request, now)
    }

    pub fn knowledge_expand(
        &self,
        id: &str,
        mode: QueryMode,
        include_candidates: bool,
        now: i64,
    ) -> Result<memora_knowledge::Expansion> {
        memora_knowledge::expand(
            &self.knowledge()?,
            &[id.to_string()],
            memora_knowledge::templates(mode),
            memora_knowledge::Direction::Both,
            2,
            include_candidates,
            now,
        )
    }

    #[cfg(feature = "code")]
    pub fn code_def(
        &self,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::DefResult> {
        self.engine().code_def(name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_explain(
        &self,
        name: &str,
        file: Option<&str>,
    ) -> Result<memora_context::code::ExplainResult> {
        self.engine().code_explain(name, file)
    }
    #[cfg(feature = "code")]
    pub fn code_neighbors(
        &self,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<memora_context::code::NeighborResult> {
        self.engine()
            .code_neighbors(name, file, relation, direction, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_impact(
        &self,
        name: &str,
        file: Option<&str>,
        depth: usize,
    ) -> Result<memora_context::code::ImpactReport> {
        self.engine().code_impact(name, file, depth)
    }
    #[cfg(feature = "code")]
    pub fn code_commit(
        &self,
        rev: &str,
    ) -> Result<(
        memora_context::code::CommitInfo,
        memora_context::code::ChangeSet,
    )> {
        self.engine().code_commit(rev)
    }
    #[cfg(feature = "code")]
    pub fn code_diff(&self, base: &str, head: &str) -> Result<memora_context::code::ChangeSet> {
        self.engine().code_diff(base, head)
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot(&self) -> Result<String> {
        self.engine().code_snapshot()
    }
    #[cfg(feature = "code")]
    pub fn code_snapshot_head(&self, revision: &str) -> Result<String> {
        self.engine().code_snapshot_head(revision)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols(&self, file: Option<&str>) -> Result<String> {
        self.engine().code_symbols(file)
    }
    #[cfg(feature = "code")]
    pub fn code_symbols_head(&self, revision: &str, file: Option<&str>) -> Result<String> {
        self.engine().code_symbols_head(revision, file)
    }
    #[cfg(feature = "code")]
    pub fn code_edges(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.engine().code_edges(from, to, relation)
    }
    #[cfg(feature = "code")]
    pub fn code_edges_head(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.engine().code_edges_head(revision, from, to, relation)
    }
    #[cfg(feature = "code")]
    pub fn code_health(&self) -> Result<memora_context::code::HealthReport> {
        self.engine().code_health()
    }
    #[cfg(feature = "code")]
    pub fn code_capabilities(&self) -> memora_context::code::Capabilities {
        self.engine().code_capabilities()
    }
}

/// Re-export the L0 crates so hosts can depend on runtime alone later.
pub use memora_handoff as handoff;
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
        let id = service.propose(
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
        service.review(id, memora_memory::Review::Approve, "local", 2)?;
        let context = service.recall(&ContextRequest::new("runtime boundary", 4096), 3)?;
        assert!(context.text.contains("runtime boundary") || context.selected.contains(&id));
        assert_eq!(
            service.project(),
            dir.path().canonicalize()?.to_str().unwrap()
        );
        let _ = storage::unix_now();
        let _ = model::client(1);
        Ok(())
    }
}
