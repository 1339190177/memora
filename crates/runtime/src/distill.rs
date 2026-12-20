//! Deterministic distillation of recurring session and checkpoint patterns.
//!
//! Candidates are stored as pending memories with `memory_locus` anchors and
//! evidence rows that name the supporting sessions, checkpoints, and symbols.
//! Review stays on the existing approve/reject path. Distillation never
//! confirms a candidate and never deletes a conflicting record.

use crate::graph;
use anyhow::{Result, ensure};
use memora_memory::{CodeLocus, Kind, MemoryStore, Proposal};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const MIN_SUPPORT: usize = 2;
const TOPIC_PREFIX: &str = "distill:";
const EVIDENCE_AGENT: &str = "distill";
const PENDING_LABEL: &str = "pending distilled candidate";

#[derive(Clone, Debug, Serialize)]
pub struct DistillEvidence {
    pub sessions: Vec<String>,
    pub checkpoints: Vec<String>,
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DistillCandidate {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub topic: String,
    pub content: String,
    pub pattern: String,
    pub replaces: Option<i64>,
    pub conflict: Option<i64>,
    pub evidence: DistillEvidence,
}

#[derive(Clone, Debug, Serialize)]
pub struct DistillReport {
    pub created: usize,
    pub reused: usize,
    pub conflicts: usize,
    pub candidates: Vec<DistillCandidate>,
}

#[derive(Clone, Debug)]
struct LocusKey {
    path: String,
    stable_id: String,
    symbol_name: String,
}

impl LocusKey {
    fn id(&self) -> String {
        if !self.stable_id.is_empty() {
            self.stable_id.clone()
        } else if !self.symbol_name.is_empty() {
            format!("{}#{}", self.path, self.symbol_name)
        } else {
            self.path.clone()
        }
    }

    fn label(&self) -> String {
        if !self.symbol_name.is_empty() {
            format!("{} ({})", self.symbol_name, self.path)
        } else if !self.stable_id.is_empty() {
            format!("{} ({})", self.stable_id, self.path)
        } else {
            self.path.clone()
        }
    }
}

#[derive(Clone, Debug)]
struct PatternHit {
    pattern: &'static str,
    kind: Kind,
    locus: LocusKey,
    content: String,
    sessions: BTreeSet<String>,
    checkpoints: BTreeSet<String>,
}

pub fn is_distilled_topic(topic: Option<&str>) -> bool {
    topic.is_some_and(|value| value.starts_with(TOPIC_PREFIX))
}

pub fn run(store: &mut MemoryStore, _root: &Path, now: i64) -> Result<DistillReport> {
    memora_handoff::CheckpointStore::ensure_schema(store.connection())?;
    graph::ensure_schema(store.connection())?;
    let project = store.project().to_string();
    let hits = detect(store.connection(), &project)?;
    let mut created = 0usize;
    let mut reused = 0usize;
    let mut conflicts = 0usize;
    for hit in hits {
        let topic = topic_for(hit.pattern, &hit.locus.id());
        if let Some(existing) = find_topic(store.connection(), &project, &topic)? {
            refresh_links(store, existing, &hit)?;
            reused += 1;
            if mark_conflict(store, existing, &hit, now)? {
                conflicts += 1;
            }
            continue;
        }
        if confirmed_same_content(store.connection(), &project, &hit)? {
            continue;
        }
        let id = store.propose(
            "distill",
            Proposal {
                kind: hit.kind,
                content: hit.content.clone(),
                topic: Some(topic),
                valid_until: None,
                replaces: None,
            },
            now,
        )?;
        let state: String = store.connection().query_row(
            "SELECT state FROM memory WHERE id=? AND project=?",
            params![id, project],
            |row| row.get(0),
        )?;
        ensure!(state == "pending", "distilled items must stay pending");
        refresh_links(store, id, &hit)?;
        created += 1;
        if mark_conflict(store, id, &hit, now)? {
            conflicts += 1;
        }
    }
    graph::backfill(store.connection(), &project, Path::new(&project), now)?;
    Ok(DistillReport {
        created,
        reused,
        conflicts,
        candidates: list(store, None, now)?,
    })
}

pub fn list(store: &MemoryStore, id: Option<i64>, _now: i64) -> Result<Vec<DistillCandidate>> {
    let project = store.project();
    let mut sql = String::from(
        "SELECT id, kind, state, ifnull(topic,''), content, replaces
         FROM memory WHERE project=?1 AND topic LIKE 'distill:%'",
    );
    if id.is_some() {
        sql.push_str(" AND id=?2");
    } else {
        sql.push_str(" AND ?2=?2");
    }
    sql.push_str(" ORDER BY id");
    let mut stmt = store.connection().prepare(&sql)?;
    let rows = stmt.query_map(params![project, id.unwrap_or(0)], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            json_text(row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (memory_id, kind, state, topic, content, replaces) = row?;
        out.push(DistillCandidate {
            id: memory_id,
            kind,
            state,
            pattern: pattern_from_topic(&topic),
            topic,
            content,
            replaces,
            conflict: conflict_target(store.connection(), memory_id)?,
            evidence: load_evidence(store.connection(), memory_id)?,
        });
    }
    Ok(out)
}

fn detect(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    let mut hits = Vec::new();
    hits.extend(recurring_changes(db, project)?);
    hits.extend(repeated_failures(db, project)?);
    hits.extend(repeated_skills(db, project)?);
    hits.extend(repeated_decisions(db, project)?);
    hits.extend(repeated_session_outcomes(db, project)?);
    hits.sort_by(|a, b| {
        a.pattern
            .cmp(b.pattern)
            .then_with(|| a.locus.id().cmp(&b.locus.id()))
    });
    hits.dedup_by(|a, b| a.pattern == b.pattern && a.locus.id() == b.locus.id());
    Ok(hits)
}

fn recurring_changes(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    if !graph::table_exists(db, "work_checkpoint_change")? {
        return Ok(Vec::new());
    }
    let mut grouped: BTreeMap<String, (LocusKey, BTreeSet<String>)> = BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT checkpoint_id, path, ifnull(stable_id,''), ifnull(symbol_name,'')
         FROM work_checkpoint_change WHERE project=?
         ORDER BY checkpoint_id, path, stable_id, symbol_name",
    )?;
    for row in stmt.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })? {
        let (checkpoint, path, stable_id, symbol_name) = row?;
        if path.is_empty() {
            continue;
        }
        let locus = LocusKey {
            path,
            stable_id,
            symbol_name,
        };
        grouped
            .entry(locus.id())
            .or_insert_with(|| (locus, BTreeSet::new()))
            .1
            .insert(checkpoint);
    }
    let mut hits = Vec::new();
    for (_, (locus, checkpoints)) in grouped {
        if checkpoints.len() < MIN_SUPPORT {
            continue;
        }
        let sessions = sessions_for(db, project, &checkpoints)?;
        hits.push(PatternHit {
            pattern: "recurring_change",
            kind: Kind::Semantic,
            content: format!(
                "Recurring change to {} across native checkpoints.",
                locus.label()
            ),
            locus,
            sessions,
            checkpoints,
        });
    }
    Ok(hits)
}

fn repeated_failures(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    if !graph::table_exists(db, "work_checkpoint_validation")? {
        return Ok(Vec::new());
    }
    let mut grouped: BTreeMap<String, (LocusKey, BTreeSet<String>)> = BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT checkpoint_id, kind, status, ifnull(target_paths,'[]')
         FROM work_checkpoint_validation WHERE project=?
         ORDER BY checkpoint_id, id",
    )?;
    for row in stmt.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })? {
        let (checkpoint, _kind, status, targets) = row?;
        if status != "failed" {
            continue;
        }
        for locus in loci_for_checkpoint(db, project, &checkpoint, &targets)? {
            grouped
                .entry(locus.id())
                .or_insert_with(|| (locus, BTreeSet::new()))
                .1
                .insert(checkpoint.clone());
        }
    }
    let mut hits = Vec::new();
    for (_, (locus, checkpoints)) in grouped {
        if checkpoints.len() < MIN_SUPPORT {
            continue;
        }
        let sessions = sessions_for(db, project, &checkpoints)?;
        hits.push(PatternHit {
            pattern: "validation_failure",
            kind: Kind::Constraint,
            content: format!(
                "Repeated validation failure on {} across native checkpoints.",
                locus.label()
            ),
            locus,
            sessions,
            checkpoints,
        });
    }
    Ok(hits)
}

fn repeated_skills(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    if !graph::table_exists(db, "work_checkpoint_validation")? {
        return Ok(Vec::new());
    }
    let mut grouped: BTreeMap<String, (LocusKey, BTreeSet<String>)> = BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT checkpoint_id, status, ifnull(target_paths,'[]')
         FROM work_checkpoint_validation WHERE project=?
         ORDER BY checkpoint_id, id",
    )?;
    for row in stmt.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })? {
        let (checkpoint, status, targets) = row?;
        if status != "passed" {
            continue;
        }
        for locus in loci_for_checkpoint(db, project, &checkpoint, &targets)? {
            grouped
                .entry(locus.id())
                .or_insert_with(|| (locus, BTreeSet::new()))
                .1
                .insert(checkpoint.clone());
        }
    }
    let mut hits = Vec::new();
    for (_, (locus, checkpoints)) in grouped {
        if checkpoints.len() < MIN_SUPPORT {
            continue;
        }
        let sessions = sessions_for(db, project, &checkpoints)?;
        hits.push(PatternHit {
            pattern: "repeated_skill",
            kind: Kind::Procedural,
            content: format!(
                "Repeated successful validation on {} across native checkpoints.",
                locus.label()
            ),
            locus,
            sessions,
            checkpoints,
        });
    }
    Ok(hits)
}

fn repeated_decisions(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    if !graph::table_exists(db, "memory_locus")? {
        return Ok(Vec::new());
    }
    let mut grouped: BTreeMap<String, (LocusKey, BTreeSet<i64>, BTreeSet<String>)> =
        BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT m.id, m.kind, l.path, l.stable_id, l.symbol_name
         FROM memory m JOIN memory_locus l ON l.memory_id=m.id
         WHERE m.project=? AND m.state IN ('pending','active')
           AND m.kind IN ('\"decision\"','\"constraint\"','decision','constraint')
           AND ifnull(m.topic,'') NOT LIKE 'distill:%'
         ORDER BY m.id, l.path, l.stable_id, l.symbol_name",
    )?;
    for row in stmt.query_map([project], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })? {
        let (id, _kind, path, stable_id, symbol_name) = row?;
        if path.is_empty() {
            continue;
        }
        let locus = LocusKey {
            path,
            stable_id,
            symbol_name,
        };
        let entry = grouped
            .entry(locus.id())
            .or_insert_with(|| (locus, BTreeSet::new(), BTreeSet::new()));
        entry.1.insert(id);
    }
    let mut hits = Vec::new();
    for (_, (locus, ids, _)) in grouped {
        if ids.len() < MIN_SUPPORT {
            continue;
        }
        let mut sessions = BTreeSet::new();
        let mut checkpoints = BTreeSet::new();
        for id in &ids {
            sessions.extend(sessions_for_memory(db, project, *id)?);
            checkpoints.extend(checkpoints_for_locus(db, project, &locus)?);
        }
        hits.push(PatternHit {
            pattern: "repeated_decision",
            kind: Kind::Decision,
            content: format!(
                "Repeated decisions or constraints recorded against {}.",
                locus.label()
            ),
            locus,
            sessions,
            checkpoints,
        });
    }
    Ok(hits)
}

fn repeated_session_outcomes(db: &Connection, project: &str) -> Result<Vec<PatternHit>> {
    if !graph::table_exists(db, "work_checkpoint")? {
        return Ok(Vec::new());
    }
    let mut grouped: BTreeMap<String, (LocusKey, BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT id FROM work_checkpoint
         WHERE project=? AND review_status='rejected'
         ORDER BY id",
    )?;
    let rejected: Vec<String> = stmt
        .query_map([project], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for checkpoint in rejected {
        let sessions = sessions_for(db, project, &BTreeSet::from([checkpoint.clone()]))?;
        if sessions.is_empty() {
            continue;
        }
        for locus in loci_for_checkpoint(db, project, &checkpoint, "[]")? {
            let entry = grouped
                .entry(locus.id())
                .or_insert_with(|| (locus, BTreeSet::new(), BTreeSet::new()));
            entry.1.insert(checkpoint.clone());
            entry.2.extend(sessions.iter().cloned());
        }
    }
    let mut hits = Vec::new();
    for (_, (locus, checkpoints, sessions)) in grouped {
        if checkpoints.len() < MIN_SUPPORT && sessions.len() < MIN_SUPPORT {
            continue;
        }
        hits.push(PatternHit {
            pattern: "failed_session",
            kind: Kind::ClosedNegative,
            content: format!(
                "Repeated failed or abandoned session outcomes tied to {}.",
                locus.label()
            ),
            locus,
            sessions,
            checkpoints,
        });
    }
    Ok(hits)
}

fn loci_for_checkpoint(
    db: &Connection,
    project: &str,
    checkpoint: &str,
    targets: &str,
) -> Result<Vec<LocusKey>> {
    let mut loci = Vec::new();
    if graph::table_exists(db, "work_checkpoint_change")? {
        let mut stmt = db.prepare(
            "SELECT path, ifnull(stable_id,''), ifnull(symbol_name,'')
             FROM work_checkpoint_change
             WHERE project=? AND checkpoint_id=?
             ORDER BY path, stable_id, symbol_name",
        )?;
        for row in stmt.query_map(params![project, checkpoint], |row| {
            Ok(LocusKey {
                path: row.get(0)?,
                stable_id: row.get(1)?,
                symbol_name: row.get(2)?,
            })
        })? {
            let locus = row?;
            if !locus.path.is_empty() {
                loci.push(locus);
            }
        }
    }
    if loci.is_empty() {
        for path in parse_paths(targets) {
            loci.push(LocusKey {
                path,
                stable_id: String::new(),
                symbol_name: String::new(),
            });
        }
    }
    Ok(loci)
}

fn sessions_for(
    db: &Connection,
    project: &str,
    checkpoints: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let mut sessions = BTreeSet::new();
    if !graph::table_exists(db, "work_checkpoint_slice")? {
        return Ok(sessions);
    }
    let mut stmt = db.prepare(
        "SELECT DISTINCT session_id FROM work_checkpoint_slice
         WHERE project=? AND checkpoint_id=? ORDER BY session_id",
    )?;
    for checkpoint in checkpoints {
        for session in
            stmt.query_map(params![project, checkpoint], |row| row.get::<_, String>(0))?
        {
            let session = session?;
            if !session.is_empty() {
                sessions.insert(session);
            }
        }
    }
    Ok(sessions)
}

fn sessions_for_memory(db: &Connection, project: &str, memory_id: i64) -> Result<BTreeSet<String>> {
    let mut sessions = BTreeSet::new();
    let mut stmt = db.prepare(
        "SELECT path FROM evidence e JOIN memory m ON m.id=e.memory_id
         WHERE m.project=? AND e.memory_id=? AND e.live=1
         ORDER BY path",
    )?;
    for path in stmt.query_map(params![project, memory_id], |row| row.get::<_, String>(0))? {
        let path = path?;
        if let Some(session) = session_from_path(&path) {
            sessions.insert(session);
        }
    }
    Ok(sessions)
}

fn checkpoints_for_locus(
    db: &Connection,
    project: &str,
    locus: &LocusKey,
) -> Result<BTreeSet<String>> {
    let mut checkpoints = BTreeSet::new();
    if !graph::table_exists(db, "work_checkpoint_change")? {
        return Ok(checkpoints);
    }
    let mut stmt = db.prepare(
        "SELECT DISTINCT checkpoint_id FROM work_checkpoint_change
         WHERE project=? AND path=?
           AND (?='' OR ifnull(stable_id,'')=? OR ifnull(symbol_name,'')=?)
         ORDER BY checkpoint_id",
    )?;
    let symbol = if locus.symbol_name.is_empty() {
        locus.stable_id.as_str()
    } else {
        locus.symbol_name.as_str()
    };
    for id in stmt.query_map(
        params![
            project,
            locus.path,
            symbol,
            locus.stable_id,
            locus.symbol_name
        ],
        |row| row.get::<_, String>(0),
    )? {
        checkpoints.insert(id?);
    }
    Ok(checkpoints)
}

fn refresh_links(store: &MemoryStore, id: i64, hit: &PatternHit) -> Result<()> {
    if !hit.locus.path.is_empty() {
        store.bind_locus(
            id,
            &CodeLocus {
                path: hit.locus.path.clone(),
                stable_id: hit.locus.stable_id.clone(),
                symbol_name: hit.locus.symbol_name.clone(),
                ..Default::default()
            },
        )?;
    }
    let db = store.connection();
    insert_evidence(db, id, "pattern", &format!("pattern:{}", hit.pattern), "v1")?;
    insert_evidence(
        db,
        id,
        "symbol",
        &format!("symbol:{}", hit.locus.id()),
        &hit.locus.path,
    )?;
    for checkpoint in &hit.checkpoints {
        insert_evidence(
            db,
            id,
            "checkpoint",
            &format!("checkpoint:{checkpoint}"),
            checkpoint,
        )?;
    }
    for session in &hit.sessions {
        insert_evidence(db, id, "session", &format!("session:{session}"), session)?;
    }
    Ok(())
}

fn mark_conflict(store: &MemoryStore, id: i64, hit: &PatternHit, now: i64) -> Result<bool> {
    let Some(old) = confirmed_conflict(store.connection(), store.project(), id, hit, now)? else {
        return Ok(false);
    };
    store.connection().execute(
        "UPDATE memory SET replaces=? WHERE id=? AND project=? AND state='pending'",
        params![old, id, store.project()],
    )?;
    insert_evidence(
        store.connection(),
        id,
        "conflict",
        &format!("conflict:{old}"),
        &old.to_string(),
    )?;
    Ok(true)
}

fn confirmed_conflict(
    db: &Connection,
    project: &str,
    candidate: i64,
    hit: &PatternHit,
    _now: i64,
) -> Result<Option<i64>> {
    if !graph::table_exists(db, "memory_locus")? {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT m.id, m.content FROM memory m
         JOIN memory_locus l ON l.memory_id=m.id
         WHERE m.project=?1 AND m.state='active' AND m.id!=?2
           AND ifnull(m.topic,'') NOT LIKE 'distill:%'
           AND l.path=?3
           AND (?4='' OR l.stable_id=?4 OR l.symbol_name=?5 OR ?5='')
         ORDER BY m.id",
    )?;
    let mut rows = stmt.query(params![
        project,
        candidate,
        hit.locus.path,
        hit.locus.stable_id,
        hit.locus.symbol_name
    ])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let content: String = row.get(1)?;
        if content.trim() != hit.content.trim() {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn confirmed_same_content(db: &Connection, project: &str, hit: &PatternHit) -> Result<bool> {
    if !graph::table_exists(db, "memory_locus")? {
        return Ok(false);
    }
    Ok(db
        .prepare(
            "SELECT 1 FROM memory m
             JOIN memory_locus l ON l.memory_id=m.id
             WHERE m.project=?1 AND m.state='active' AND m.content=?2 AND l.path=?3
             LIMIT 1",
        )?
        .exists(params![project, hit.content, hit.locus.path])?)
}

fn find_topic(db: &Connection, project: &str, topic: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT id FROM memory WHERE project=? AND topic=? ORDER BY id LIMIT 1",
            params![project, topic],
            |row| row.get(0),
        )
        .optional()?)
}

fn insert_evidence(
    db: &Connection,
    memory_id: i64,
    role: &str,
    path: &str,
    position: &str,
) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO evidence(memory_id,agent,path,position,role,event_time,hash,live)
         VALUES(?1,?2,?3,?4,?5,NULL,?6,1)",
        params![
            memory_id,
            EVIDENCE_AGENT,
            path,
            position,
            role,
            blake3::hash(path.as_bytes()).to_hex().as_str()
        ],
    )?;
    Ok(())
}

fn load_evidence(db: &Connection, memory_id: i64) -> Result<DistillEvidence> {
    let mut evidence = DistillEvidence {
        sessions: Vec::new(),
        checkpoints: Vec::new(),
        path: String::new(),
        stable_id: String::new(),
        symbol_name: String::new(),
    };
    let mut stmt = db.prepare(
        "SELECT path, role FROM evidence
         WHERE memory_id=? AND agent=? AND live=1
         ORDER BY role, path",
    )?;
    for row in stmt.query_map(params![memory_id, EVIDENCE_AGENT], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (path, role) = row?;
        match role.as_str() {
            "session" => {
                if let Some(session) = path.strip_prefix("session:") {
                    evidence.sessions.push(session.to_string());
                }
            }
            "checkpoint" => {
                if let Some(checkpoint) = path.strip_prefix("checkpoint:") {
                    evidence.checkpoints.push(checkpoint.to_string());
                }
            }
            _ => {}
        }
    }
    if graph::table_exists(db, "memory_locus")? {
        let locus: Option<(String, String, String)> = db
            .query_row(
                "SELECT path, stable_id, symbol_name FROM memory_locus
                 WHERE memory_id=? ORDER BY path, stable_id, symbol_name LIMIT 1",
                [memory_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((path, stable_id, symbol_name)) = locus {
            evidence.path = path;
            evidence.stable_id = stable_id;
            evidence.symbol_name = symbol_name;
        }
    }
    evidence.sessions.sort();
    evidence.sessions.dedup();
    evidence.checkpoints.sort();
    evidence.checkpoints.dedup();
    Ok(evidence)
}

fn conflict_target(db: &Connection, memory_id: i64) -> Result<Option<i64>> {
    let path: Option<String> = db
        .query_row(
            "SELECT path FROM evidence
             WHERE memory_id=? AND agent=? AND role='conflict' AND live=1
             ORDER BY path LIMIT 1",
            params![memory_id, EVIDENCE_AGENT],
            |row| row.get(0),
        )
        .optional()?;
    Ok(path.and_then(|value| value.strip_prefix("conflict:")?.parse().ok()))
}

fn topic_for(pattern: &str, locus: &str) -> String {
    format!("{TOPIC_PREFIX}{pattern}:{locus}").to_lowercase()
}

fn pattern_from_topic(topic: &str) -> String {
    topic
        .strip_prefix(TOPIC_PREFIX)
        .and_then(|rest| rest.split_once(':').map(|(pattern, _)| pattern.to_string()))
        .unwrap_or_else(|| topic.to_string())
}

fn parse_paths(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn session_from_path(path: &str) -> Option<String> {
    let name = Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(path);
    if name.is_empty() || name == "proposal" {
        None
    } else {
        Some(name.to_string())
    }
}

fn json_text(value: String) -> String {
    value.trim_matches('"').to_string()
}

pub fn project_graph(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !graph::table_exists(db, "memory")? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT id, kind, content, state, ifnull(topic,''), replaces
         FROM memory WHERE project=? AND topic LIKE 'distill:%'
         ORDER BY id",
    )?;
    let rows = stmt.query_map([project], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            json_text(row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
        ))
    })?;
    for row in rows {
        let (id, kind, content, state, _topic, replaces) = row?;
        if !matches!(state.as_str(), "pending" | "active") {
            continue;
        }
        if state == "pending" && !pending_sources_live(db, id)? {
            continue;
        }
        let node_kind = if kind == "decision" {
            "decision"
        } else {
            "memory"
        };
        let key = id.to_string();
        let label = if state == "active" {
            content.chars().take(80).collect::<String>()
        } else {
            PENDING_LABEL.to_string()
        };
        let evidence = load_evidence(db, id)?;
        graph::upsert_projected_node(
            db,
            project,
            node_kind,
            &key,
            &label,
            &evidence.path,
            &evidence.symbol_name,
            now,
        )?;
        graph::upsert_projected_node(
            db,
            project,
            "memory",
            &key,
            &label,
            &evidence.path,
            &evidence.symbol_name,
            now,
        )?;
        if !evidence.path.is_empty() {
            graph::upsert_projected_node(
                db,
                project,
                "file",
                &evidence.path,
                &evidence.path,
                &evidence.path,
                "",
                now,
            )?;
            graph::upsert_projected_edge(
                db,
                project,
                node_kind,
                &key,
                "file",
                &evidence.path,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
        }
        if !evidence.stable_id.is_empty() || !evidence.symbol_name.is_empty() {
            let symbol = graph::resolve_projected_symbol(
                db,
                project,
                &evidence.path,
                &evidence.stable_id,
                &evidence.symbol_name,
            )?;
            graph::ensure_projected_node(
                db,
                project,
                "code_symbol",
                &symbol,
                &evidence.symbol_name,
                &evidence.path,
                &evidence.symbol_name,
                now,
            )?;
            graph::upsert_projected_edge(
                db,
                project,
                node_kind,
                &key,
                "code_symbol",
                &symbol,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
            graph::upsert_projected_edge(
                db,
                project,
                "code_symbol",
                &symbol,
                node_kind,
                &key,
                "DISTILLED_FROM",
                "extracted",
                now,
            )?;
        }
        for checkpoint in &evidence.checkpoints {
            graph::upsert_projected_node(
                db,
                project,
                "checkpoint",
                checkpoint,
                checkpoint,
                "",
                "",
                now,
            )?;
            graph::upsert_projected_edge(
                db,
                project,
                node_kind,
                &key,
                "checkpoint",
                checkpoint,
                "SUPPORTED_BY",
                "exact",
                now,
            )?;
        }
        for session in &evidence.sessions {
            graph::upsert_projected_node(db, project, "session", session, session, "", "", now)?;
            graph::upsert_projected_edge(
                db,
                project,
                node_kind,
                &key,
                "session",
                session,
                "SUPPORTED_BY",
                "exact",
                now,
            )?;
        }
        if let Some(old) = replaces.or(conflict_target(db, id)?) {
            let old_kind = memory_node_kind(db, old)?;
            if graph::memory_is_active(db, project, old, now)? {
                graph::upsert_projected_edge(
                    db,
                    project,
                    node_kind,
                    &key,
                    old_kind,
                    &old.to_string(),
                    "SUPERSEDES",
                    "extracted",
                    now,
                )?;
                graph::upsert_projected_edge(
                    db,
                    project,
                    node_kind,
                    &key,
                    old_kind,
                    &old.to_string(),
                    "CONFLICTS_WITH",
                    "extracted",
                    now,
                )?;
            }
        }
    }
    Ok(())
}

pub fn distilled_pending_visible(
    db: &Connection,
    project: &str,
    id: i64,
    _now: i64,
) -> Result<bool> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT state, topic FROM memory WHERE id=? AND project=?",
            params![id, project],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((state, topic)) = row else {
        return Ok(false);
    };
    Ok(state == "pending" && is_distilled_topic(topic.as_deref()) && pending_sources_live(db, id)?)
}

fn pending_sources_live(db: &Connection, id: i64) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM evidence WHERE memory_id=? AND live=1 LIMIT 1")?
        .exists([id])?)
}

fn memory_node_kind(db: &Connection, memory_id: i64) -> Result<&'static str> {
    let kind: Option<String> = db
        .query_row("SELECT kind FROM memory WHERE id=?", [memory_id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(
        if kind.as_deref().map(|value| value.trim_matches('"')) == Some("decision") {
            "decision"
        } else {
            "memory"
        },
    )
}
