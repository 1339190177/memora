//! Enrich code symbol history with co-temporal sessions and Decision memories.
use crate::MemoraService;
use anyhow::Result;
use memora_context::session::SessionQuery;
use memora_memory::{Kind, State};
use serde::Serialize;

const WINDOW_SECS: i64 = 86_400;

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
    #[cfg(feature = "code")]
    let stamps: Vec<i64> = history.events.iter().map(|event| event.timestamp).collect();
    #[cfg(not(feature = "code"))]
    let stamps: Vec<i64> = Vec::new();

    let mut sessions = Vec::new();
    let mut query = SessionQuery::new(symbol);
    query.limit = 50;
    if let Ok(page) = service.engine().search_sessions(&query, now) {
        for hit in page.items {
            if matches!(
                hit.state,
                State::Rejected | State::Revoked | State::Superseded | State::Expired
            ) {
                continue;
            }
            let observed = hit
                .event_time
                .as_deref()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            if in_window(observed, &stamps) || stamps.is_empty() {
                sessions.push(LinkedSession {
                    memory_id: hit.id,
                    excerpt: hit.content.chars().take(160).collect(),
                    observed_at: observed,
                });
            }
        }
    }

    let mut decisions = Vec::new();
    for memory in service.search(Some(symbol), Some(State::Active), 20, now)? {
        if memory.kind != Kind::Decision {
            continue;
        }
        if in_window(memory.observed_at, &stamps) || stamps.is_empty() {
            decisions.push(LinkedDecision {
                memory_id: memory.id,
                content: memory.content,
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

fn in_window(observed: i64, stamps: &[i64]) -> bool {
    if stamps.is_empty() || observed == 0 {
        return stamps.is_empty();
    }
    stamps
        .iter()
        .any(|stamp| (observed - stamp).abs() <= WINDOW_SECS)
}
