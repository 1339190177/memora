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
            if hit.state != State::Active {
                continue;
            }
            let observed = session_observed_at(service, hit.id, hit.event_time.as_deref(), now);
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

fn session_observed_at(
    service: &MemoraService,
    memory_id: i64,
    event_time: Option<&str>,
    now: i64,
) -> i64 {
    if let Some(parsed) = event_time.and_then(parse_event_time) {
        return parsed;
    }
    service
        .explain(memory_id, now)
        .map(|explained| explained.memory.observed_at)
        .unwrap_or(0)
}

fn parse_event_time(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(raw) = trimmed.parse::<i64>() {
        return Some(if raw >= 1_000_000_000_000 {
            raw / 1000
        } else {
            raw
        });
    }
    parse_rfc3339(trimmed)
}

fn parse_rfc3339(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year: i32 = value.get(0..4)?.parse().ok()?;
    let month: u32 = value.get(5..7)?.parse().ok()?;
    let day: u32 = value.get(8..10)?.parse().ok()?;
    if !matches!(bytes.get(4), Some(b'-'))
        || !matches!(bytes.get(7), Some(b'-'))
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || !matches!(bytes.get(13), Some(b':'))
        || !matches!(bytes.get(16), Some(b':'))
    {
        return None;
    }
    let hour: u32 = value.get(11..13)?.parse().ok()?;
    let minute: u32 = value.get(14..16)?.parse().ok()?;
    let second: u32 = value.get(17..19)?.parse().ok()?;
    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = &value[19..];
    if rest.starts_with('.') {
        let digits = rest[1..]
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        rest = &rest[1 + digits..];
    }
    let offset = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day)?;
    Some(
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - offset,
    )
}

fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    let mut y = i64::from(year);
    let m = i64::from(month);
    let d = i64::from(day);
    y -= i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn in_window(observed: i64, stamps: &[i64]) -> bool {
    if stamps.is_empty() || observed == 0 {
        return stamps.is_empty();
    }
    stamps
        .iter()
        .any(|stamp| (observed - stamp).abs() <= WINDOW_SECS)
}

#[cfg(test)]
mod tests {
    use super::parse_event_time;

    #[test]
    fn parses_rfc3339_and_millisecond_epochs() {
        assert_eq!(
            parse_event_time("2026-12-19T10:28:00Z"),
            Some(1_797_676_080)
        );
        assert_eq!(
            parse_event_time("2026-12-19T18:28:00+08:00"),
            Some(1_797_676_080)
        );
        assert_eq!(parse_event_time("1797676080123"), Some(1_797_676_080));
        assert_eq!(parse_event_time("1797676080"), Some(1_797_676_080));
        assert_eq!(parse_event_time("not-a-time"), None);
    }
}
