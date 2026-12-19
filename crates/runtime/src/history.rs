//! Enrich code symbol history with co-temporal sessions and Decision memories.
use crate::MemoraService;
use anyhow::Result;
use memora_memory::{Kind, State};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct LinkedSession {
    pub memory_id: i64,
    pub excerpt: String,
    pub observed_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkedDecision {
    pub memory_id: i64,
    pub content: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct EnrichedHistory {
    #[cfg(feature = "code")]
    #[serde(flatten)]
    pub history: memora_code::HistoryReport,
    #[cfg(not(feature = "code"))]
    pub symbol: String,
    #[cfg(not(feature = "code"))]
    pub events: Vec<serde_json::Value>,
    pub sessions: Vec<LinkedSession>,
    pub decisions: Vec<LinkedDecision>,
}

pub fn symbol_history(service: &MemoraService, symbol: &str, now: i64) -> Result<EnrichedHistory> {
    #[cfg(feature = "code")]
    let history = service.engine().code_index().symbol_history(symbol)?;
    let mut sessions = Vec::new();
    let mut decisions = Vec::new();
    let hits = service.search(Some(symbol), None, 20, now)?;
    for memory in hits {
        if memory.kind == Kind::Decision && memory.state == State::Active {
            decisions.push(LinkedDecision {
                memory_id: memory.id,
                content: memory.content.clone(),
            });
        }
        #[cfg(feature = "code")]
        let related = history.events.iter().any(|event| {
            (memory.observed_at - event.timestamp).abs() <= 86_400
                || memory.content.contains(&event.path)
                || memory.content.contains(symbol)
        });
        #[cfg(not(feature = "code"))]
        let related = memory.content.contains(symbol);
        if related {
            sessions.push(LinkedSession {
                memory_id: memory.id,
                excerpt: memory.content.chars().take(160).collect(),
                observed_at: memory.observed_at,
            });
        }
    }
    Ok(EnrichedHistory {
        #[cfg(feature = "code")]
        history,
        #[cfg(not(feature = "code"))]
        symbol: symbol.to_owned(),
        #[cfg(not(feature = "code"))]
        events: Vec::new(),
        sessions,
        decisions,
    })
}
