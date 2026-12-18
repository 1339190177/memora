//! Trusted, local history. An occurrence identifies a live evidence row in this
//! database, not a deduplicated memory. No source file is opened at query time.
use crate::{ContextEngine, RetrievalMode};
use anyhow::{Context as _, Result, ensure};
use memora_memory::{
    Kind, State, query,
    store::{SCOPED, name},
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::path::Path;

pub struct SessionQuery<'a> {
    pub query: &'a str,
    pub agent: Option<&'a str>,
    pub kind: Option<Kind>,
    pub limit: u32,
    pub offset: u32,
}
impl<'a> SessionQuery<'a> {
    pub fn new(query: &'a str) -> Self {
        Self {
            query,
            agent: None,
            kind: None,
            limit: 20,
            offset: 0,
        }
    }
}
#[derive(Serialize, Debug)]
pub struct SessionPage {
    pub items: Vec<SessionHit>,
    pub total: usize,
    pub mode: RetrievalMode,
}
#[derive(Serialize, Debug)]
pub struct SessionHit {
    pub occurrence: i64,
    pub id: i64,
    pub agent: String,
    pub session: String,
    pub role: String,
    pub event_time: Option<String>,
    pub content: String,
    pub state: State,
    pub kind: Kind,
    pub similarity: Option<f32>,
}
#[derive(Serialize, Debug)]
pub struct SessionMessage {
    pub occurrence: i64,
    pub id: i64,
    pub role: String,
    pub content: String,
    pub event_time: Option<String>,
    pub number: usize,
}
#[derive(Serialize, Debug)]
pub struct SessionWindow {
    pub agent: String,
    pub session: String,
    pub total: usize,
    pub matched: usize,
    pub messages: Vec<SessionMessage>,
    /// Disjoint final messages let a reviewer spot later corrections.
    pub closing: Vec<SessionMessage>,
}

fn session_name(agent: &str, path: &str, position: &str) -> String {
    if agent == "opencode" {
        position
            .split_once(':')
            .map_or(position, |p| p.0)
            .to_string()
    } else {
        Path::new(path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

pub(crate) fn excerpt(content: &str, q: &str) -> String {
    let lower = content.to_ascii_lowercase();
    let pos = q
        .split_whitespace()
        .filter_map(|word| lower.find(&word.to_ascii_lowercase()))
        .min()
        .unwrap_or(0);
    let start = content[..pos]
        .char_indices()
        .rev()
        .nth(64)
        .map_or(0, |(i, _)| i);
    let mut s: String = content[start..].chars().take(240).collect();
    if start + s.len() < content.len() {
        s.push('…');
    }
    if start > 0 {
        s.insert(0, '…');
    }
    s
}

impl ContextEngine<'_> {
    /// Search conversations only. Keep every occurrence, including repeated text
    /// across sessions. A missing model never drops exact keyword matches.
    pub fn search_sessions(&self, request: &SessionQuery<'_>, now: i64) -> Result<SessionPage> {
        let mut page = self.session_candidates(request, now, request.query.trim(), true)?;
        for hit in &mut page.items {
            hit.content = excerpt(&hit.content, request.query.trim());
        }
        Ok(page)
    }

    pub(crate) fn session_candidates(
        &self,
        request: &SessionQuery<'_>,
        now: i64,
        keywords: &str,
        semantic: bool,
    ) -> Result<SessionPage> {
        ensure!((1..=100).contains(&request.limit), "limit must be 1..100");
        let q = request.query.trim();
        let terms = (!keywords.is_empty())
            .then(|| query(keywords))
            .transpose()?;
        let (mode, dense) = if semantic {
            self.history_neighbors(q, now)
        } else {
            (RetrievalMode::Lexical, Default::default())
        };
        let encoded = serde_json::to_string(&dense)?;
        // Page over evidence IDs, not message bodies. Fetch visibility and content
        // only for that page. The count survives an offset past the last match.
        // Let FTS drive the join for selective queries. A browse request has
        // no FTS expression and only walks memories in this project.
        let candidates = if terms.is_none() {
            "SELECT id,NULL AS score,NULL AS similarity FROM memory WHERE project=?1"
        } else {
            "SELECT id,min(score) AS score,max(similarity) AS similarity FROM (
                SELECT rowid AS id,bm25(terms) AS score,NULL AS similarity FROM terms WHERE terms MATCH ?3
                UNION ALL
                SELECT CAST(key AS INTEGER),NULL,value FROM json_each(?4)
            ) GROUP BY id"
        };
        let sql = format!("{SCOPED},
        candidates AS MATERIALIZED ({candidates}),
        hits AS MATERIALIZED (
          SELECT e.rowid AS occurrence,c.score,c.similarity,m.observed_at
          FROM candidates c CROSS JOIN memory m ON m.id=c.id CROSS JOIN evidence e ON e.memory_id=m.id
          WHERE m.project=?1 AND e.live AND e.role IN ('user','assistant')
            AND (?5 IS NULL OR e.agent=?5) AND (?6 IS NULL OR m.kind=?6)
        ), page AS (
          SELECT * FROM hits ORDER BY (score IS NOT NULL) DESC,score,similarity DESC,observed_at DESC,occurrence DESC
          LIMIT ?7 OFFSET ?8
        ), details AS MATERIALIZED (
          SELECT p.*,m.id,e.agent,e.path,e.position,e.role,e.event_time,m.content,m.status,m.kind
          FROM page p CROSS JOIN evidence e ON e.rowid=p.occurrence CROSS JOIN scoped m ON m.id=e.memory_id
        )
        SELECT d.occurrence,d.id,d.agent,d.path,d.position,d.role,d.event_time,d.content,d.status,d.kind,
               d.similarity,t.n
        FROM (SELECT count(*) AS n FROM hits) t LEFT JOIN details d ON 1
        ORDER BY (d.score IS NOT NULL) DESC,d.score,d.similarity DESC,d.observed_at DESC,d.occurrence DESC");
        let mut stmt = self.db.prepare(&sql)?;
        let mut rows = stmt.query(params![
            self.project,
            now,
            terms,
            encoded,
            request.agent,
            request.kind.map(name),
            request.limit,
            request.offset
        ])?;
        let mut items = Vec::new();
        let mut total = 0;
        while let Some(r) = rows.next()? {
            total = r.get::<_, i64>(11)? as usize;
            let Some(occurrence) = r.get(0)? else { break };
            let agent: String = r.get(2)?;
            let session = session_name(&agent, &r.get::<_, String>(3)?, &r.get::<_, String>(4)?);
            items.push(SessionHit {
                occurrence,
                id: r.get(1)?,
                agent,
                session,
                role: r.get(5)?,
                event_time: r.get(6)?,
                content: r.get(7)?,
                state: serde_json::from_value(r.get::<_, String>(8)?.into())?,
                kind: serde_json::from_value(r.get::<_, String>(9)?.into())?,
                similarity: r.get(10)?,
            });
        }
        Ok(SessionPage { items, total, mode })
    }

    fn history_neighbors(
        &self,
        _q: &str,
        _now: i64,
    ) -> (RetrievalMode, std::collections::HashMap<i64, f32>) {
        #[cfg(feature = "local-model")]
        if !_q.is_empty() {
            match memora_memory::embedding::scores(self.db, self.project, _q, _now, true) {
                Ok(mut scores) if !scores.is_empty() => {
                    scores.retain(|_, s| *s >= crate::retrieval::MIN_SIMILARITY);
                    return (RetrievalMode::Hybrid, scores);
                }
                Err(_) => return (RetrievalMode::EmbeddingOffline, Default::default()),
                _ => {}
            }
        }
        (RetrievalMode::Lexical, Default::default())
    }

    /// JSONL offsets are numeric. OpenCode stores many sessions in one database
    /// and must be partitioned by session ID before ordering by part timestamp.
    pub fn session_window(
        &self,
        occurrence: i64,
        before: usize,
        after: usize,
    ) -> Result<SessionWindow> {
        ensure!(
            before <= 32 && after <= 32,
            "window must be at most 32 messages per side"
        );
        let (agent, path, position): (String, String, String) = self
            .db
            .query_row(
                "SELECT e.agent,e.path,e.position FROM evidence e JOIN memory m ON e.memory_id=m.id
             WHERE m.project=? AND e.rowid=? AND e.live AND e.role IN ('user','assistant')",
                params![self.project, occurrence],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .context("会话记录不可用，请重新搜索")?;
        let session = session_name(&agent, &path, &position);
        let mut stmt=self.db.prepare("WITH ordered AS (
            SELECT e.rowid AS occurrence,e.memory_id,e.role,e.event_time,
            row_number() OVER(ORDER BY CASE WHEN e.agent='opencode' THEN CAST(e.event_time AS INTEGER)
              ELSE CAST(substr(e.position,6) AS INTEGER) END,e.position,e.rowid) AS n,
            count(*) OVER() AS total
            FROM evidence e JOIN memory m ON e.memory_id=m.id
            WHERE m.project=?1 AND e.agent=?2 AND e.path=?3 AND e.live AND e.role IN ('user','assistant')
              AND (e.agent!='opencode' OR substr(e.position,1,instr(e.position,':')-1)=?4)
        ), target AS (SELECT n AS anchor FROM ordered WHERE occurrence=?5)
        SELECT o.occurrence,o.memory_id,o.role,m.content,o.event_time,o.n,o.total,anchor
        FROM ordered o JOIN memory m ON m.id=o.memory_id CROSS JOIN target
        WHERE o.n BETWEEN anchor-?6 AND anchor+?7 OR (o.n>anchor+?7 AND o.n>o.total-2) ORDER BY o.n")?;
        let mut rows = stmt.query(params![
            self.project,
            agent,
            path,
            session,
            occurrence,
            before as i64,
            after as i64
        ])?;
        let mut messages = Vec::new();
        let mut closing = Vec::new();
        let mut total = 0;
        while let Some(r) = rows.next()? {
            let msg = SessionMessage {
                occurrence: r.get(0)?,
                id: r.get(1)?,
                role: r.get(2)?,
                content: r.get(3)?,
                event_time: r.get(4)?,
                number: r.get::<_, i64>(5)? as usize,
            };
            total = r.get::<_, i64>(6)? as usize;
            if msg.number > r.get::<_, i64>(7)? as usize + after {
                closing.push(msg)
            } else {
                messages.push(msg)
            }
        }
        let matched = messages
            .iter()
            .position(|m| m.occurrence == occurrence)
            .context("会话记录已变更")?;
        Ok(SessionWindow {
            agent,
            session,
            total,
            matched,
            messages,
            closing,
        })
    }
}
