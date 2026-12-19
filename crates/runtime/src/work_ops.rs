use crate::MemoraService;
use anyhow::Result;
use memora_handoff::{
    ContextPage, HandoffResult, PrepareRequest, PrepareResult, RefreshDiff, SessionRefInput,
    WorkHandoff, WorkHandoffStatus, WorkHandoffView, WorkStore,
};

impl MemoraService {
    fn work_store(&self) -> Result<WorkStore<'_>> {
        WorkStore::new(self.store.connection(), self.store.project())
    }

    pub fn work_handoff_prepare(
        &self,
        actor: &str,
        request: &PrepareRequest,
        code_enabled: bool,
        now: i64,
    ) -> Result<PrepareResult> {
        memora_handoff::validate_prepare(request)?;
        let built = self.build_handoff_pack(request, code_enabled, now)?;
        self.work_store()?
            .prepare(actor, request, built.content, now)
    }

    pub fn work_handoff_get(&self, handoff_id: &str, now: i64) -> Result<WorkHandoffView> {
        let mut view = self.work_store()?.get(handoff_id, now)?;
        if let Some(pack_id) = view.handoff.context_pack_id.clone() {
            view.freshness = Some(self.live_pack_freshness(&pack_id, now)?);
        }
        Ok(view)
    }

    pub fn work_handoff_list(
        &self,
        status: Option<WorkHandoffStatus>,
        work_item_id: Option<&str>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<WorkHandoff>> {
        self.work_store()?.list(status, work_item_id, limit, now)
    }

    pub fn work_handoff_accept(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        target_session: Option<&SessionRefInput>,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .accept(actor, handoff_id, expected_version, target_session, now)
    }

    pub fn work_handoff_context(
        &self,
        handoff_id: &str,
        section: Option<&str>,
        cursor: Option<&str>,
        max_bytes: Option<usize>,
        now: i64,
    ) -> Result<ContextPage> {
        let mut page = self
            .work_store()?
            .context(handoff_id, section, cursor, max_bytes, now)?;
        page.freshness = self.live_pack_freshness(&page.context_pack_id, now)?;
        Ok(page)
    }

    pub fn work_handoff_complete(
        &mut self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        outcome: &str,
        result: HandoffResult,
        now: i64,
    ) -> Result<WorkHandoffView> {
        let view = self.work_store()?.complete(
            actor,
            handoff_id,
            expected_version,
            outcome,
            result.clone(),
            now,
        )?;
        self.propose_result_candidate(actor, &result, now)?;
        self.work_handoff_get(&view.handoff.id, now)
    }

    pub fn work_handoff_reject(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        reason: Option<&str>,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .reject(actor, handoff_id, expected_version, reason, now)
    }

    pub fn work_handoff_cancel(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .cancel(actor, handoff_id, expected_version, now)
    }

    pub fn work_handoff_renew(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?
            .renew(actor, handoff_id, expected_version, now)
    }

    pub fn work_handoff_refresh(
        &self,
        actor: &str,
        handoff_id: &str,
        expected_version: i64,
        code_enabled: bool,
        now: i64,
    ) -> Result<(WorkHandoffView, RefreshDiff)> {
        let view = self.work_store()?.get(handoff_id, now)?;
        let request = PrepareRequest {
            work_item: memora_handoff::WorkItemInput {
                id: Some(view.work_item.id.clone()),
                title: Some(view.work_item.title.clone()),
                goal: Some(view.work_item.goal.clone()),
                acceptance_criteria: view.work_item.acceptance_criteria.clone(),
                external_ref: view.work_item.external_ref.clone(),
            },
            reason: view.handoff.reason.as_str().into(),
            target: Some(memora_handoff::TargetInput {
                agent: view.handoff.target_agent.clone(),
                role: view.handoff.target_role.clone(),
            }),
            source_session: view
                .handoff
                .from_session
                .as_ref()
                .map(|session| SessionRefInput {
                    provider: Some(session.provider.clone()),
                    native_session_id: session.native_session_id.clone(),
                    imported_session_ref: session.imported_session_ref.clone(),
                    previous_native_session_id: None,
                }),
            progress: Default::default(),
            decisions: Vec::new(),
            workspace: None,
            context_request: memora_handoff::ContextRequestInput {
                query: Some(view.work_item.goal.clone()),
                include_memory: true,
                include_code: code_enabled,
                include_domain: true,
                budget_bytes: view
                    .context_pack
                    .as_ref()
                    .map(|pack| pack.budget_bytes)
                    .unwrap_or(memora_handoff::DEFAULT_BUDGET_BYTES),
                ..Default::default()
            },
            idempotency_key: None,
            expires_at: None,
        };
        let built = self.build_handoff_pack(&request, code_enabled, now)?;
        self.work_store()?
            .refresh(actor, handoff_id, expected_version, built.content, now)
    }

    pub fn work_handoff_recover(
        &self,
        actor: &str,
        handoff_id: &str,
        now: i64,
    ) -> Result<WorkHandoff> {
        self.work_store()?.recover(actor, handoff_id, now)
    }

    fn live_pack_freshness(
        &self,
        pack_id: &str,
        now: i64,
    ) -> Result<memora_handoff::PackFreshness> {
        let view_digest: String = self.store.connection().query_row(
            "SELECT revision_json FROM handoff_context_pack WHERE project=?1 AND id=?2",
            rusqlite::params![self.store.project(), pack_id],
            |row| row.get(0),
        )?;
        let revision: memora_handoff::PackRevision = serde_json::from_str(&view_digest)?;
        if let Some(watermark) = revision.memory_watermark {
            let current = self.current_memory_watermark(now)?;
            if current != watermark {
                return Ok(memora_handoff::PackFreshness::Stale);
            }
        }
        if let Some(head) = revision.base_commit
            && let Ok(Some(local)) =
                memora_handoff::detect_head(std::path::Path::new(self.store.project()))
            && local != head
        {
            return Ok(memora_handoff::PackFreshness::Stale);
        }
        Ok(memora_handoff::PackFreshness::Current)
    }

    pub(crate) fn current_memory_watermark(&self, now: i64) -> Result<String> {
        let memories = self.search(None, Some(memora_memory::State::Active), 100, now)?;
        let mut hasher = blake3::Hasher::new();
        for memory in memories {
            hasher.update(&memory.id.to_le_bytes());
            hasher.update(memory.content.as_bytes());
        }
        Ok(format!("blake3:{}", hasher.finalize().to_hex()))
    }

    fn propose_result_candidate(
        &mut self,
        actor: &str,
        result: &HandoffResult,
        now: i64,
    ) -> Result<()> {
        if result.summary.trim().is_empty() {
            return Ok(());
        }
        let _ = self.propose(
            actor,
            memora_memory::Proposal {
                kind: memora_memory::Kind::Episodic,
                content: format!("Handoff result candidate: {}", result.summary),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            now,
        );
        Ok(())
    }
}
