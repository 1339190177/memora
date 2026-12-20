//! Enrich code symbol history with sessions, checkpoints, and Decision memories.
use crate::MemoraService;
use crate::graph;
use anyhow::Result;
use memora_context::session::SessionQuery;
use memora_memory::{Kind, State};
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeSet;

const WINDOW_SECS: i64 = 86_400;

#[derive(Clone, Debug, Serialize)]
pub struct LinkedSession {
    pub memory_id: i64,
    pub excerpt: String,
    pub observed_at: i64,
    pub match_kind: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkedDecision {
    pub memory_id: i64,
    pub content: String,
    pub match_kind: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkedCheckpoint {
    pub id: String,
    pub intent: String,
    pub match_kind: String,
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
    pub checkpoints: Vec<LinkedCheckpoint>,
}

pub fn symbol_history(service: &MemoraService, symbol: &str, now: i64) -> Result<EnrichedHistory> {
    #[cfg(feature = "code")]
    let history = service.engine().code_index().symbol_history(symbol)?;
    #[cfg(feature = "code")]
    let stamps: Vec<i64> = history.events.iter().map(|event| event.timestamp).collect();
    #[cfg(not(feature = "code"))]
    let stamps: Vec<i64> = Vec::new();

    let _ = graph::ensure_synced(
        service.connection(),
        service.project(),
        std::path::Path::new(service.project()),
        now,
    );

    let ids = resolve_symbol_ids(service, symbol)?;
    let mut sessions = exact_sessions(service, symbol, &ids, now)?;
    let mut decisions = exact_decisions(service, &ids, now)?;
    let mut checkpoints = exact_checkpoints(service, symbol, &ids)?;

    if sessions.is_empty() {
        sessions = heuristic_sessions(service, symbol, &stamps, now)?;
    }
    if decisions.is_empty() {
        decisions = heuristic_decisions(service, symbol, &stamps, now)?;
    }
    if checkpoints.is_empty() {
        checkpoints = heuristic_checkpoints(service, symbol)?;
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
        checkpoints,
    })
}

fn resolve_symbol_ids(service: &MemoraService, symbol: &str) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    ids.insert(symbol.to_string());
    if graph::table_exists(service.connection(), "code_symbol")?
        && graph::table_exists(service.connection(), "code_file")?
    {
        let mut stmt = service.connection().prepare(
            "SELECT s.stable_id, s.name, s.qualified FROM code_symbol s
             JOIN code_file f ON f.id=s.file
             WHERE f.project=?1 AND (s.stable_id=?2 OR s.name=?2 OR s.qualified=?2)",
        )?;
        let rows = stmt.query_map(params![service.project(), symbol], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (stable_id, name, qualified) = row?;
            if !stable_id.is_empty() {
                ids.insert(stable_id);
            }
            ids.insert(name);
            ids.insert(qualified);
        }
    }
    Ok(ids)
}

fn exact_sessions(
    service: &MemoraService,
    symbol: &str,
    ids: &BTreeSet<String>,
    now: i64,
) -> Result<Vec<LinkedSession>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if graph::table_exists(service.connection(), "work_checkpoint_change")?
        && graph::table_exists(service.connection(), "work_checkpoint_slice")?
    {
        let mut stmt = service.connection().prepare(
            "SELECT DISTINCT s.session_id
             FROM work_checkpoint_change c
             JOIN work_checkpoint_slice s ON s.checkpoint_id=c.checkpoint_id
             WHERE c.project=?1 AND (
               c.stable_id=?2 OR c.symbol_name=?2
               OR c.stable_id IN (SELECT value FROM json_each(?3))
               OR c.symbol_name IN (SELECT value FROM json_each(?3))
             )
             ORDER BY s.session_id",
        )?;
        let id_json = serde_json::to_string(&ids.iter().cloned().collect::<Vec<_>>())?;
        let sessions = stmt
            .query_map(params![service.project(), symbol, id_json], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for session_id in sessions {
            let mut query = SessionQuery::new(&session_id);
            query.limit = 20;
            if let Ok(page) = service.engine().search_sessions(&query, now) {
                for hit in page.items {
                    if hit.state != State::Active || !seen.insert(hit.id) {
                        continue;
                    }
                    out.push(LinkedSession {
                        memory_id: hit.id,
                        excerpt: hit.content.chars().take(160).collect(),
                        observed_at: session_observed_at(
                            service,
                            hit.id,
                            hit.event_time.as_deref(),
                            now,
                        ),
                        match_kind: "exact".into(),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn exact_decisions(
    service: &MemoraService,
    ids: &BTreeSet<String>,
    now: i64,
) -> Result<Vec<LinkedDecision>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if !graph::table_exists(service.connection(), "memory_locus")? {
        return Ok(out);
    }
    let id_json = serde_json::to_string(&ids.iter().cloned().collect::<Vec<_>>())?;
    let mut stmt = service.connection().prepare(
        "SELECT m.id, m.content, m.kind
         FROM memory_locus l JOIN memory m ON m.id=l.memory_id
         WHERE m.project=?1 AND m.state='active'
           AND (m.valid_until IS NULL OR m.valid_until>?2)
           AND (l.stable_id IN (SELECT value FROM json_each(?3))
                OR l.symbol_name IN (SELECT value FROM json_each(?3)))
         ORDER BY m.id",
    )?;
    let rows = stmt.query_map(params![service.project(), now, id_json], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (id, content, kind) = row?;
        if kind.trim_matches('"') != "decision" || !seen.insert(id) {
            continue;
        }
        out.push(LinkedDecision {
            memory_id: id,
            content,
            match_kind: "exact".into(),
        });
    }
    Ok(out)
}

fn exact_checkpoints(
    service: &MemoraService,
    symbol: &str,
    ids: &BTreeSet<String>,
) -> Result<Vec<LinkedCheckpoint>> {
    let mut out = Vec::new();
    if !graph::table_exists(service.connection(), "work_checkpoint_change")? {
        return Ok(out);
    }
    let id_json = serde_json::to_string(&ids.iter().cloned().collect::<Vec<_>>())?;
    let mut path_clause = String::new();
    if graph::table_exists(service.connection(), "memory_locus")? {
        path_clause.push_str(
            "OR c.path IN (
               SELECT l.path FROM memory_locus l
               WHERE l.symbol_name=?2 OR l.stable_id=?2
                  OR l.symbol_name IN (SELECT value FROM json_each(?3))
                  OR l.stable_id IN (SELECT value FROM json_each(?3))
             )",
        );
    }
    if graph::table_exists(service.connection(), "code_symbol")?
        && graph::table_exists(service.connection(), "code_file")?
    {
        path_clause.push_str(
            " OR c.path IN (
               SELECT f.path FROM code_symbol s JOIN code_file f ON f.id=s.file
               WHERE f.project=?1 AND (s.stable_id=?2 OR s.name=?2 OR s.qualified=?2
                 OR s.stable_id IN (SELECT value FROM json_each(?3)))
             )",
        );
    }
    let mut stmt = service.connection().prepare(&format!(
        "SELECT DISTINCT w.id, w.intent
         FROM work_checkpoint_change c
         JOIN work_checkpoint w ON w.id=c.checkpoint_id
         WHERE c.project=?1 AND (
           c.stable_id=?2 OR c.symbol_name=?2
           OR c.stable_id IN (SELECT value FROM json_each(?3))
           OR c.symbol_name IN (SELECT value FROM json_each(?3))
           {path_clause}
         )
         ORDER BY w.id"
    ))?;
    let rows = stmt.query_map(params![service.project(), symbol, id_json], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, intent) = row?;
        out.push(LinkedCheckpoint {
            id,
            intent,
            match_kind: "exact".into(),
        });
    }
    Ok(out)
}

fn heuristic_sessions(
    service: &MemoraService,
    symbol: &str,
    stamps: &[i64],
    now: i64,
) -> Result<Vec<LinkedSession>> {
    let mut sessions = Vec::new();
    let mut query = SessionQuery::new(symbol);
    query.limit = 50;
    if let Ok(page) = service.engine().search_sessions(&query, now) {
        for hit in page.items {
            if hit.state != State::Active {
                continue;
            }
            let observed = session_observed_at(service, hit.id, hit.event_time.as_deref(), now);
            if in_window(observed, stamps) || stamps.is_empty() {
                sessions.push(LinkedSession {
                    memory_id: hit.id,
                    excerpt: hit.content.chars().take(160).collect(),
                    observed_at: observed,
                    match_kind: "heuristic".into(),
                });
            }
        }
    }
    Ok(sessions)
}

fn heuristic_decisions(
    service: &MemoraService,
    symbol: &str,
    stamps: &[i64],
    now: i64,
) -> Result<Vec<LinkedDecision>> {
    let mut decisions = Vec::new();
    for memory in service.search(Some(symbol), Some(State::Active), 20, now)? {
        if memory.kind != Kind::Decision {
            continue;
        }
        if in_window(memory.observed_at, stamps) || stamps.is_empty() {
            decisions.push(LinkedDecision {
                memory_id: memory.id,
                content: memory.content,
                match_kind: "heuristic".into(),
            });
        }
    }
    Ok(decisions)
}

fn heuristic_checkpoints(service: &MemoraService, symbol: &str) -> Result<Vec<LinkedCheckpoint>> {
    let mut out = Vec::new();
    if let Ok(views) = service.checkpoint_for_symbol(symbol) {
        for view in views {
            out.push(LinkedCheckpoint {
                id: view.checkpoint.id,
                intent: view.checkpoint.intent,
                match_kind: "heuristic".into(),
            });
        }
    }
    Ok(out)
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
