//! Project-scoped ACP server host over [`MemoraService`].
use crate::MemoraService;
use anyhow::Result;
use memora_context::{ContextRequest, PackRequest};
use memora_harness::{
    RecalledContext, ServerHost, ServerIdentity, ServerUpdate, TurnStop, serve_stdio_blocking,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const MEMORY_BUDGET: usize = 4096;
const PACK_BUDGET: usize = 8192;
const CHUNK_CHARS: usize = 96;

/// Serve `memora acp` for one project-bound [`MemoraService`].
pub fn serve(service: MemoraService) -> Result<()> {
    serve_stdio_blocking(Arc::new(AcpHost::new(service)))
}

struct SessionRecord {
    cwd: PathBuf,
}

/// Runtime adapter that recalls memory, code, and graph context for ACP turns.
pub struct AcpHost {
    service: Mutex<MemoraService>,
    project: PathBuf,
    sessions: Mutex<HashMap<String, SessionRecord>>,
    next_id: AtomicU64,
    cancelled: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl AcpHost {
    pub fn new(service: MemoraService) -> Self {
        let project = PathBuf::from(service.project());
        Self {
            service: Mutex::new(service),
            project,
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            cancelled: Mutex::new(HashMap::new()),
        }
    }

    fn session_cancel_flag(&self, session_id: &str) -> Arc<AtomicBool> {
        self.cancelled
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone()
    }

    fn require_session(&self, session_id: &str) -> Result<()> {
        anyhow::ensure!(
            self.sessions.lock().unwrap().contains_key(session_id),
            "unknown ACP session"
        );
        Ok(())
    }

    fn assemble_context(
        &self,
        session_id: Option<&str>,
        query: &str,
        cancel: &AtomicBool,
    ) -> Result<String> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(String::new());
        }
        let now = memora_storage::unix_now();
        let service = self.service.lock().unwrap();
        let mut sections = Vec::new();
        sections.push(format!("Query: {query}"));
        sections.push(format!("Project: {}", service.project()));
        if let Some(session_id) = session_id
            && let Some(session) = self.sessions.lock().unwrap().get(session_id)
        {
            sections.push(format!("Session cwd: {}", session.cwd.display()));
        }

        match service.recall(&ContextRequest::new(query, MEMORY_BUDGET), now) {
            Ok(context) if !context.text.trim().is_empty() => {
                sections.push(format!("## Memory\n{}", context.text.trim()));
            }
            Ok(_) => sections.push("## Memory\nNo approved memories matched this task.".into()),
            Err(err) => sections.push(format!("## Memory\nRecall unavailable: {err}")),
        }

        if cancel.load(Ordering::Relaxed) {
            return Ok(String::new());
        }

        let mut pack_request = PackRequest::new(query);
        pack_request.budget = Some(PACK_BUDGET);
        match service.context_pack(&pack_request, now) {
            Ok(pack) => {
                if !pack.memory_context.is_empty() {
                    let lines = pack
                        .memory_context
                        .iter()
                        .map(|item| format!("- [#{}] {}", item.id, item.content.trim()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    sections.push(format!("## Pack memory\n{lines}"));
                }
                if !pack.code_context.is_empty() {
                    let lines = pack
                        .code_context
                        .iter()
                        .map(|item| format!("- {} ({})", item.name, item.path))
                        .collect::<Vec<_>>()
                        .join("\n");
                    sections.push(format!("## Pack code\n{lines}"));
                }
                if !pack.findings.is_empty() {
                    let lines = pack
                        .findings
                        .iter()
                        .take(8)
                        .map(|item| format!("- {}: {}", item.name, item.statement.trim()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    sections.push(format!("## Domain\n{lines}"));
                }
            }
            Err(err) => sections.push(format!("## Context pack\nUnavailable: {err}")),
        }

        if cancel.load(Ordering::Relaxed) {
            return Ok(String::new());
        }

        match service.engine().code_with_options(
            query,
            memora_context::code::CodeOptions {
                limit: 8,
                semantic: false,
                history: false,
                expand: true,
                modules: false,
            },
            now,
        ) {
            Ok(code) if !code.results.hits.is_empty() => {
                let mut lines = Vec::new();
                for hit in code.results.hits.iter().take(8) {
                    lines.push(format!(
                        "- {} {}:{}-{}\n{}",
                        hit.location.name,
                        hit.location.path,
                        hit.location.start,
                        hit.location.end,
                        hit.snippet.trim()
                    ));
                }
                sections.push(format!("## Code graph\n{}", lines.join("\n")));
                if let Some(hit) = code.results.hits.first() {
                    let traverse = service.graph_traverse(
                        &crate::TraverseRequest {
                            path: Some(hit.location.path.clone()),
                            name: Some(hit.location.name.clone()),
                            depth: Some(1),
                            limit: Some(16),
                            ..Default::default()
                        },
                        now,
                    );
                    if let Ok(report) = traverse
                        && !report.nodes.is_empty()
                    {
                        let nodes = report
                            .nodes
                            .iter()
                            .take(12)
                            .map(|node| format!("- {} {} ({})", node.kind, node.label, node.key))
                            .collect::<Vec<_>>()
                            .join("\n");
                        sections.push(format!("## Graph\n{nodes}"));
                    }
                }
            }
            Ok(_) => sections.push("## Code graph\nNo indexed symbols matched this task.".into()),
            Err(_) => sections.push(
                "## Code graph\nIndex unavailable. Run `memora code-index` to enable symbol search."
                    .into(),
            ),
        }

        Ok(sections.join("\n\n"))
    }

    fn local_answer(
        &self,
        query: &str,
        context: &str,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(ServerUpdate) -> bool,
    ) -> Result<bool> {
        let settings = {
            let service = self.service.lock().unwrap();
            memora_model::Settings::read(service.connection())?
        };
        let key = memora_model::chat_key(settings.chat)?;
        if memora_memory::models::catalog(settings.chat, key.as_deref(), &settings.model).is_err() {
            return Ok(false);
        }
        let mut history = Vec::new();
        let question = if context.trim().is_empty() {
            query.to_string()
        } else {
            format!(
                "Use only the following project context. Do not invent records.\n<context>\n{context}\n</context>\nQuestion: {query}"
            )
        };
        memora_memory::reflection::chat(&settings, &mut history, question, |chunk| {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            emit(ServerUpdate::Message(chunk))
        })?;
        Ok(true)
    }

    fn stream_text(
        text: &str,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(ServerUpdate) -> bool,
    ) -> TurnStop {
        if text.is_empty() {
            return TurnStop::EndTurn;
        }
        let mut chunk = String::new();
        for ch in text.chars() {
            if cancel.load(Ordering::Relaxed) {
                return TurnStop::Cancelled;
            }
            chunk.push(ch);
            if chunk.chars().count() >= CHUNK_CHARS
                && !emit(ServerUpdate::Message(std::mem::take(&mut chunk)))
            {
                return TurnStop::Cancelled;
            }
        }
        if !chunk.is_empty() && !emit(ServerUpdate::Message(chunk)) {
            return TurnStop::Cancelled;
        }
        TurnStop::EndTurn
    }

    fn hold_for_cancel(cancel: &AtomicBool) {
        let Ok(raw) = std::env::var("MEMORA_ACP_HOLD_MS") else {
            return;
        };
        let Ok(ms) = raw.parse::<u64>() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl ServerHost for AcpHost {
    fn identity(&self) -> ServerIdentity {
        ServerIdentity {
            name: "memora".into(),
            title: "Memora".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn new_session(&self, cwd: &Path) -> Result<String> {
        let id = format!("memora-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let cwd = if cwd.as_os_str().is_empty() {
            self.project.clone()
        } else {
            cwd.to_path_buf()
        };
        self.sessions
            .lock()
            .unwrap()
            .insert(id.clone(), SessionRecord { cwd });
        self.cancelled
            .lock()
            .unwrap()
            .insert(id.clone(), Arc::new(AtomicBool::new(false)));
        Ok(id)
    }

    fn recall_context(
        &self,
        session_id: &str,
        query: &str,
        cancel: &AtomicBool,
    ) -> Result<RecalledContext> {
        self.require_session(session_id)?;
        Ok(RecalledContext {
            text: self.assemble_context(Some(session_id), query, cancel)?,
        })
    }

    fn prompt(
        &self,
        session_id: &str,
        prompt: &str,
        cancel: &AtomicBool,
        emit: &mut dyn FnMut(ServerUpdate) -> bool,
    ) -> Result<TurnStop> {
        self.require_session(session_id)?;
        let flag = self.session_cancel_flag(session_id);
        flag.store(false, Ordering::Relaxed);
        Self::hold_for_cancel(cancel);
        if cancel.load(Ordering::Relaxed) || flag.load(Ordering::Relaxed) {
            return Ok(TurnStop::Cancelled);
        }
        let context = self.assemble_context(Some(session_id), prompt, cancel)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(TurnStop::Cancelled);
        }
        if !context.trim().is_empty()
            && !emit(ServerUpdate::Thought(
                "Using recalled project memory, code, and graph context.".into(),
            ))
        {
            return Ok(TurnStop::Cancelled);
        }
        match self.local_answer(prompt, &context, cancel, emit) {
            Ok(true) => {
                if cancel.load(Ordering::Relaxed) {
                    Ok(TurnStop::Cancelled)
                } else {
                    Ok(TurnStop::EndTurn)
                }
            }
            Ok(false) | Err(_) => {
                let body = if context.trim().is_empty() {
                    format!(
                        "Memora has no local chat model running. Structured context for `{prompt}` is empty."
                    )
                } else {
                    format!(
                        "Memora has no local chat model running. Returning structured project context.\n\n{context}"
                    )
                };
                Ok(Self::stream_text(&body, cancel, emit))
            }
        }
    }

    fn cancel(&self, session_id: &str) {
        self.session_cancel_flag(session_id)
            .store(true, Ordering::Relaxed);
    }
}

impl AcpHost {
    /// Assemble the deterministic structured context used when no local model is running.
    pub fn structured_context(&self, query: &str) -> Result<String> {
        self.assemble_context(None, query, &AtomicBool::new(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, Proposal, Review};

    #[test]
    fn structured_context_includes_approved_memory_without_a_local_model() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut service = MemoraService::open(":memory:", dir.path())?;
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep ACP sessions bound to one project".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        service.review(id, Review::Approve, "local", 2)?;
        let host = AcpHost::new(service);
        let session = host.new_session(dir.path())?;
        let recalled = host.recall_context(&session, "ACP sessions", &AtomicBool::new(false))?;
        assert!(
            recalled
                .text
                .contains("Keep ACP sessions bound to one project"),
            "{}",
            recalled.text
        );
        let mut chunks = Vec::new();
        let stop = host.prompt(
            &session,
            "ACP sessions",
            &AtomicBool::new(false),
            &mut |update| {
                if let ServerUpdate::Message(text) = update {
                    chunks.push(text);
                }
                true
            },
        )?;
        assert_eq!(stop, TurnStop::EndTurn);
        let answer = chunks.concat();
        assert!(answer.contains("no local chat model running"), "{answer}");
        assert!(
            answer.contains("Keep ACP sessions bound to one project"),
            "{answer}"
        );
        host.cancel(&session);
        let cancelled = host.prompt(
            &session,
            "ACP sessions",
            &AtomicBool::new(true),
            &mut |_| true,
        )?;
        assert_eq!(cancelled, TurnStop::Cancelled);
        let _ = host.structured_context("ACP sessions")?;
        Ok(())
    }

    #[test]
    fn unknown_session_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let service = MemoraService::open(":memory:", dir.path()).unwrap();
        let host = AcpHost::new(service);
        let err = host
            .recall_context("missing", "query", &AtomicBool::new(false))
            .unwrap_err();
        assert!(err.to_string().contains("unknown ACP session"));
    }
}
