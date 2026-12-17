use crate::domain::*;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

pub struct Center {
    pub(crate) db: Connection,
    pub(crate) project: String,
}
pub(crate) fn name<T: Serialize>(v: T) -> String {
    serde_json::to_string(&v)
        .unwrap()
        .trim_matches('"')
        .to_string()
}
fn decode<T: DeserializeOwned>(r: &Row, col: usize) -> rusqlite::Result<T> {
    let value: String = r.get(col)?;
    serde_json::from_value(value.into()).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(crate) const SCOPED: &str = "WITH scoped AS (
 SELECT *,CASE
 WHEN state IN ('active','pending') AND (sources=0 OR missing_support) THEN 'stale'
 WHEN state IN ('active','pending') AND valid_until<=?2 THEN 'expired'
 ELSE state END AS status FROM supported_memory WHERE project=?1
) ";
const READ: &str = "SELECT id,kind,content,topic,status,observed_at,valid_from,valid_until,replaces,sources FROM scoped ";
pub(crate) fn memory(r: &Row) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: r.get(0)?,
        kind: decode(r, 1)?,
        content: r.get(2)?,
        topic: r.get(3)?,
        state: decode(r, 4)?,
        observed_at: r.get(5)?,
        valid_from: r.get(6)?,
        valid_until: r.get(7)?,
        replaces: r.get(8)?,
        sources: r.get::<_, i64>(9)? as usize,
    })
}
fn get(db: &Connection, project: &str, id: i64, now: i64) -> Result<Memory> {
    Ok(db.query_row(
        &format!("{SCOPED}{READ} WHERE id=?3"),
        params![project, now, id],
        memory,
    )?)
}
fn owner(db: &Connection, project: &str, m: &Memory, now: i64) -> Result<Option<i64>> {
    if let Some(topic) = &m.topic {
        return Ok(db
            .query_row(
                &format!("{SCOPED}{READ} WHERE topic=?3 AND status='active'"),
                params![project, now, topic],
                memory,
            )
            .optional()?
            .map(|m| m.id));
    }
    if let Some(id) = m.replaces
        && get(db, project, id, now)?.state == State::Active
    {
        return Ok(Some(id));
    }
    Ok(None)
}

pub(crate) fn insert(
    tx: &Transaction,
    project: &str,
    p: &Proposal,
    now: i64,
    actor: &str,
    origin: &str,
) -> Result<i64> {
    let hash = blake3::hash(&serde_json::to_vec(&(origin, p))?)
        .to_hex()
        .to_string();
    let changed=tx.execute("INSERT OR IGNORE INTO memory(project,fingerprint,kind,content,topic,observed_at,valid_until,replaces) VALUES(?,?,?,?,?,?,?,?)",
        params![project,hash,name(p.kind),p.content,p.topic,now,p.valid_until,p.replaces])?;
    if changed == 0 {
        return Ok(tx.query_row(
            "SELECT id FROM memory WHERE project=? AND fingerprint=?",
            params![project, hash],
            |r| r.get(0),
        )?);
    }
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO terms(rowid,body) VALUES(?,?)",
        params![id, tokens(&p.content)],
    )?;
    tx.execute(
        "INSERT INTO audit VALUES(?,?,?,'proposed')",
        params![id, now, actor],
    )?;
    Ok(id)
}
impl Center {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        let project = project.as_ref().canonicalize()?;
        ensure!(project.is_dir(), "project must be a directory");
        let db = Connection::open(path)?;
        db.execute_batch(include_str!("schema.sql"))?;
        Ok(Self {
            db,
            project: project
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("expected UTF-8 path"))?
                .into(),
        })
    }
    pub fn propose(&mut self, actor: &str, mut p: Proposal, now: i64) -> Result<i64> {
        p.content = p.content.trim().into();
        p.topic = p.topic.map(|s| s.trim().to_lowercase());
        p.validate(now)?;
        let tx = self.db.transaction()?;
        if let Some(old) = p.replaces {
            let prev = get(&tx, &self.project, old, now)?;
            ensure!(
                prev.state == State::Active,
                "replacement requires a current memory"
            );
            if p.topic.is_none() {
                p.topic = prev.topic.clone();
            }
            ensure!(prev.topic == p.topic, "topic mismatch");
        }
        let id = insert(&tx, &self.project, &p, now, actor, "proposal")?;
        tx.execute(
            "INSERT OR IGNORE INTO evidence VALUES(?,?,'proposal',?,'author',NULL,?,1)",
            params![
                id,
                actor,
                id.to_string(),
                blake3::hash(p.content.as_bytes()).to_hex().as_str()
            ],
        )?;
        tx.commit()?;
        Ok(id)
    }
    /// Link a reviewer-authored summary to original observations. Every input
    /// must retain at least one live source. Summaries never depend on summaries.
    pub fn distill(
        &mut self,
        actor: &str,
        mut observations: Vec<i64>,
        content: String,
        kind: Kind,
        now: i64,
    ) -> Result<i64> {
        observations.sort_unstable();
        observations.dedup();
        ensure!(!observations.is_empty(), "select one or more observations");
        let p = Proposal {
            kind,
            content: content.trim().into(),
            topic: None,
            replaces: None,
            valid_until: None,
        };
        p.validate(now)?;
        let tx = self.db.transaction()?;
        let key = format!("summary:{observations:?}");
        let id = insert(&tx, &self.project, &p, now, actor, &key)?;
        for input in observations {
            let m = get(&tx, &self.project, input, now)?;
            let original:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM evidence WHERE memory_id=? AND path!='proposal' AND live)",[input],|r|r.get(0))?;
            ensure!(
                original && matches!(m.state, State::Active | State::Pending),
                "expected live imported observations"
            );
            tx.execute(
                "INSERT OR IGNORE INTO support VALUES(?,?)",
                params![id, input],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }
    pub fn review(&mut self, id: i64, action: Review, actor: &str, now: i64) -> Result<State> {
        let tx = self.db.transaction()?;
        let m = get(&tx, &self.project, id, now)?;
        let next = m.transition(action, owner(&tx, &self.project, &m, now)?)?;
        if next == State::Active {
            if let Some(old) = m.replaces {
                tx.execute(
                    "UPDATE memory SET state='superseded',valid_until=? WHERE id=?",
                    params![now, old],
                )?;
                tx.execute(
                    "INSERT INTO audit VALUES(?,?,?,'superseded')",
                    params![old, now, actor],
                )?;
            }
            tx.execute(
                "UPDATE memory SET valid_from=? WHERE id=?",
                params![now, id],
            )?;
        }
        tx.execute("UPDATE memory SET state=?,valid_until=CASE WHEN ?='revoked' THEN ? ELSE valid_until END WHERE id=?",params![name(next),name(next),now,id])?;
        tx.execute(
            "INSERT INTO audit VALUES(?,?,?,?)",
            params![id, now, actor, name(next)],
        )?;
        tx.commit()?;
        Ok(next)
    }
    /// No state filter is for the local reviewer only.
    pub fn search(
        &self,
        q: Option<&str>,
        state: Option<State>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Memory>> {
        let filter = " (?3 IS NULL OR status=?3) ";
        let stmt = if q.is_some() {
            format!(
                "{SCOPED}{READ} JOIN terms ON terms.rowid=scoped.id WHERE {filter} AND terms MATCH ?4 ORDER BY bm25(terms),id DESC LIMIT ?5"
            )
        } else {
            format!("{SCOPED}{READ} WHERE {filter} AND ?4 IS NULL ORDER BY id DESC LIMIT ?5")
        };
        Ok(self
            .db
            .prepare(&stmt)?
            .query_map(
                params![
                    self.project,
                    now,
                    state.map(name),
                    q.map(query).transpose()?,
                    i64::try_from(limit)?
                ],
                memory,
            )?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn recall(&self, task: &str, budget: usize, now: i64) -> Result<Context> {
        Ok(Context::assemble(
            &self.search(Some(task), Some(State::Active), 100, now)?,
            budget,
        ))
    }
    pub fn explain(&self, id: i64, now: i64) -> Result<Explanation> {
        let m = get(&self.db, &self.project, id, now)?;
        let evidence=self.db.prepare("SELECT agent,path,position,role,event_time,hash,live FROM evidence WHERE memory_id=?1 OR memory_id IN (SELECT observation FROM support WHERE summary=?1) ORDER BY agent,path,position")?
            .query_map([id],|r|Ok(Evidence{agent:r.get(0)?,path:r.get(1)?,position:r.get(2)?,role:r.get(3)?,event_time:r.get(4)?,hash:r.get(5)?,live:r.get(6)?}))?.collect::<rusqlite::Result<_>>()?;
        let audit = self
            .db
            .prepare("SELECT at,actor,action FROM audit WHERE memory_id=? ORDER BY rowid")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let successors = self
            .db
            .prepare("SELECT id FROM memory WHERE replaces=? ORDER BY id")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let observations = self
            .db
            .prepare("SELECT observation FROM support WHERE summary=? ORDER BY observation")?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Explanation {
            observations,
            current_topic_owner: owner(&self.db, &self.project, &m, now)?,
            memory: m,
            evidence,
            audit,
            successors,
        })
    }
    pub fn counts(&self) -> Result<Vec<(String, i64, i64)>> {
        Ok(self.db.prepare("SELECT agent,count(DISTINCT path),count(DISTINCT memory_id) FROM evidence JOIN memory ON memory.id=memory_id WHERE project=? AND live GROUP BY agent ORDER BY agent")?.query_map([&self.project],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn reindex(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM terms", [])?;
        {
            let mut stmt = tx.prepare("SELECT id,content FROM memory")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                tx.execute(
                    "INSERT INTO terms(rowid,body) VALUES(?,?)",
                    params![row.get::<_, i64>(0)?, tokens(&row.get::<_, String>(1)?)],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
