//! Read-only task context across memory, optional code search, and decision ranking.
//! No workspace discovery or model lifecycle.
mod context;
mod pack;
#[cfg(feature = "local-model")]
pub mod rerank;
pub mod retrieval;
pub mod session;
use anyhow::{Result, ensure};
pub use context::Context;
use memora_memory::{Memory, State};
pub use pack::{ContextPack, MemoryProvenance, PackRequest};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct ContextRequest {
    pub task: String,
    /// Exact relative paths and identifiers. Never opened or mixed into lexical terms.
    pub files: Vec<String>,
    pub symbols: Vec<String>,
    pub budget: usize,
    pub limit: Option<usize>,
}
impl ContextRequest {
    // The ranker should see the same hints that nominated a candidate.
    // Use the same sensitivity check on the full query before any inference.
    #[cfg(feature = "local-model")]
    fn model_query(&self) -> String {
        let mut task = self.task.clone();
        for hint in self.files.iter().chain(&self.symbols) {
            task.push(' ');
            task.push_str(hint);
        }
        task
    }
    pub fn new(task: impl Into<String>, budget: usize) -> Self {
        Self {
            task: task.into(),
            budget,
            ..Default::default()
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Selected,
    OverBudget,
    RankLimit,
    BelowThreshold,
}

#[derive(Serialize)]
pub struct Candidate {
    pub id: i64,
    pub bytes: usize,
    pub signals: retrieval::Signals,
    pub relevance: Option<f32>,
    pub outcome: Outcome,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    Lexical,
    Hybrid,
    EmbeddingOffline,
    RerankOffline,
}

#[derive(Serialize)]
pub struct RecallTrace {
    pub context: Context,
    pub candidates: Vec<Candidate>,
    pub mode: RetrievalMode,
}

/// Human-only simulation. Pending records are never part of the actual run.
pub struct Inspection {
    pub actual: RecallTrace,
    pub preview: Context,
    pub results: Vec<Memory>,
    pub similarity: HashMap<i64, f32>,
    pub relevance: HashMap<i64, f32>,
}

pub struct ContextEngine<'a> {
    #[cfg(feature = "maxscore")]
    maxscore: Option<&'a memora_code::MaxScoreCache>,
    db: &'a Connection,
    project: &'a str,
}
impl<'a> ContextEngine<'a> {
    pub fn for_store(store: &'a memora_memory::MemoryStore) -> Self {
        Self::new(store.connection(), store.project())
    }
    pub fn new(db: &'a Connection, project: &'a str) -> Self {
        Self {
            db,
            project,
            #[cfg(feature = "maxscore")]
            maxscore: None,
        }
    }
    #[cfg(feature = "maxscore")]
    pub fn with_maxscore(mut self, cache: Option<&'a memora_code::MaxScoreCache>) -> Self {
        self.maxscore = cache;
        self
    }
    pub fn recall(&self, q: &ContextRequest, now: i64) -> Result<Context> {
        Ok(self.inspect(q, now)?.context)
    }
    pub fn inspect(&self, q: &ContextRequest, now: i64) -> Result<RecallTrace> {
        let mut scoring = Scoring::load(self, q, now, false)?;
        Ok(self.active(q, now, &mut scoring)?.0)
    }

    /// Compute the real projection first. A trial cannot take a slot from it.
    pub fn simulate(&self, q: &ContextRequest, trial: &[i64], now: i64) -> Result<Inspection> {
        let mut scoring = Scoring::load(self, q, now, true)?;
        let (actual, mut results) = self.active(q, now, &mut scoring)?;
        let mixed: Vec<_> = retrieval::blend(self.db, self.project, q, now, true, &scoring.scores)?
            .into_iter()
            .map(|r| r.memory)
            .collect();
        #[cfg(feature = "local-model")]
        let mixed = if !scoring.scores.is_empty() {
            let mut mixed = mixed;
            mixed.retain(|m| m.state == State::Pending || results.iter().any(|e| e.id == m.id));
            scoring.ranker.select(self.db, &scoring.query, mixed)
        } else {
            mixed
        };
        let preview = if trial.is_empty() {
            actual.context.clone()
        } else {
            Context::trial(&results, &mixed, trial, q.budget, q.limit)
        };
        results.extend(mixed.into_iter().filter(|m| m.state != State::Active));
        // Keep eligible records even when only pending records are indexed.
        let mut similarity = HashMap::new();
        let mut relevance = HashMap::new();
        for m in &results {
            if let Some(s) = scoring.scores.get(&m.id) {
                similarity.insert(m.id, *s);
            }
            if let Some(s) = scoring.relevance(m.id) {
                relevance.insert(m.id, s);
            }
        }
        Ok(Inspection {
            actual,
            preview,
            results,
            similarity,
            relevance,
        })
    }

    fn active(
        &self,
        q: &ContextRequest,
        now: i64,
        scoring: &mut Scoring,
    ) -> Result<(RecallTrace, Vec<Memory>)> {
        let scores = scoring.active.as_ref().unwrap_or(&scoring.scores);
        let ranked = retrieval::blend(self.db, self.project, q, now, false, scores)?;
        let (signals, hits): (Vec<_>, Vec<_>) = ranked
            .into_iter()
            .map(|r| {
                (
                    (r.memory.id, r.memory.context_line().len(), r.signals),
                    r.memory,
                )
            })
            .unzip();
        #[cfg(feature = "local-model")]
        let (mode, eligible) = if scoring.active_offline {
            (
                RetrievalMode::EmbeddingOffline,
                hits.into_iter().take(rerank::LIMIT).collect(),
            )
        } else if scores.is_empty() {
            (RetrievalMode::Lexical, hits)
        } else {
            let hits = scoring.ranker.select(self.db, &scoring.query, hits);
            let mode = if scoring.ranker.offline() {
                RetrievalMode::RerankOffline
            } else {
                RetrievalMode::Hybrid
            };
            (mode, hits)
        };
        #[cfg(not(feature = "local-model"))]
        let (mode, eligible) = (RetrievalMode::Lexical, hits);
        let context = Context::bounded(&eligible, q.budget, q.limit);
        let candidates = signals
            .into_iter()
            .map(|(id, bytes, signals)| {
                let relevance = scoring.relevance(id);
                let outcome = if context.selected.contains(&id) {
                    Outcome::Selected
                } else if context.over_budget.contains(&id) {
                    Outcome::OverBudget
                } else if relevance.is_some_and(|s| s < MIN_RELEVANCE)
                    && mode == RetrievalMode::Hybrid
                {
                    Outcome::BelowThreshold
                } else {
                    Outcome::RankLimit
                };
                Candidate {
                    id,
                    bytes,
                    signals,
                    relevance,
                    outcome,
                }
            })
            .collect();
        Ok((
            RecallTrace {
                context,
                candidates,
                mode,
            },
            eligible,
        ))
    }
}

const MIN_RELEVANCE: f32 = -2.;

/// Query-local scores shared by the actual and trial passes. No cache can
/// outlive a review action or a change of project.
#[derive(Default)]
struct Scoring {
    scores: HashMap<i64, f32>,
    active: Option<HashMap<i64, f32>>,
    #[cfg(feature = "local-model")]
    query: String,
    #[cfg(feature = "local-model")]
    active_offline: bool,
    #[cfg(feature = "local-model")]
    ranker: rerank::Rerank,
}
impl Scoring {
    fn relevance(&self, id: i64) -> Option<f32> {
        #[cfg(feature = "local-model")]
        {
            self.ranker.relevance.get(&id).copied()
        }
        #[cfg(not(feature = "local-model"))]
        {
            let _ = id;
            None
        }
    }
    fn load(engine: &ContextEngine<'_>, q: &ContextRequest, now: i64, lab: bool) -> Result<Self> {
        ensure!(
            q.files.len() + q.symbols.len() <= 64
                && q.files
                    .iter()
                    .chain(&q.symbols)
                    .all(|s| s.len() <= 1024 && !s.trim().is_empty()),
            "invalid task hints"
        );
        #[cfg(not(feature = "local-model"))]
        {
            let _ = (engine, now, lab);
            Ok(Self::default())
        }
        #[cfg(feature = "local-model")]
        {
            use memora_memory::{embedding, store::SCOPED};
            let query = q.model_query();
            let scores = embedding::scores(engine.db, engine.project, &query, now, lab);
            let offline = scores.is_err();
            let mut state = Self {
                query,
                scores: scores.unwrap_or_default(),
                active_offline: offline,
                ..Self::default()
            };
            if lab && (offline || !state.scores.is_empty()) {
                let mut active = HashMap::new();
                let mut stmt=engine.db.prepare(&format!("{SCOPED} SELECT s.id FROM scoped s JOIN embedding e ON e.memory_id=s.id WHERE s.status='active' AND e.model=?3"))?;
                state.active_offline = false;
                for id in stmt.query_map(
                    rusqlite::params![engine.project, now, embedding::MODEL],
                    |r| r.get::<_, i64>(0),
                )? {
                    let id = id?;
                    state.active_offline = offline;
                    if let Some(&s) = state.scores.get(&id) {
                        active.insert(id, s);
                    }
                }
                state.active = Some(active);
            }
            Ok(state)
        }
    }
}

#[cfg(feature = "code")]
pub mod code;
