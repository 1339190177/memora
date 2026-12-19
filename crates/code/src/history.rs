//! Persistent entity-to-revision reverse index built from semantic diffs.
use crate::{
    CodeIndex, GitRepo,
    diff::{self, EntityChange},
    revcache,
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

const HISTORY_LIMIT: usize = 256;

#[derive(Clone, Debug, Serialize)]
pub struct HistoryEvent {
    pub commit: String,
    pub kind: String,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stable_id: Option<String>,
    pub timestamp: i64,
    pub subject: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryReport {
    pub symbol: String,
    pub floor: Option<String>,
    pub tip: Option<String>,
    pub events: Vec<HistoryEvent>,
}

pub fn ensure(db: &Connection) -> Result<()> {
    revcache::ensure(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_entity_rev(
            project TEXT NOT NULL,
            commit_id TEXT NOT NULL,
            stable_id TEXT NOT NULL DEFAULT '',
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            kind TEXT NOT NULL,
            old_name TEXT,
            old_path TEXT,
            timestamp INTEGER NOT NULL DEFAULT 0,
            subject TEXT NOT NULL DEFAULT '',
            PRIMARY KEY(project, commit_id, stable_id, name, path, kind));
         CREATE INDEX IF NOT EXISTS code_entity_rev_name ON code_entity_rev(project, name);
         CREATE INDEX IF NOT EXISTS code_entity_rev_stable ON code_entity_rev(project, stable_id);
         CREATE TABLE IF NOT EXISTS code_history_cursor(
            project TEXT PRIMARY KEY,
            floor_commit TEXT,
            tip_commit TEXT,
            indexed_at INTEGER NOT NULL DEFAULT 0);",
    )?;
    Ok(())
}

fn record_change(
    db: &Connection,
    project: &str,
    commit: &str,
    timestamp: i64,
    subject: &str,
    change: &EntityChange,
    path: &str,
) -> Result<()> {
    let name = change
        .new_name
        .clone()
        .unwrap_or_else(|| change.name.clone());
    let file = change
        .new_path
        .clone()
        .or_else(|| change.old_path.clone())
        .unwrap_or_else(|| path.to_owned());
    db.execute(
        "INSERT OR REPLACE INTO code_entity_rev(
            project,commit_id,stable_id,name,path,kind,old_name,old_path,timestamp,subject)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            project,
            commit,
            change.stable_id.clone().unwrap_or_default(),
            name,
            file,
            change.kind,
            change.old_name,
            change.old_path,
            timestamp,
            subject
        ],
    )?;
    Ok(())
}

fn index_commits(
    db: &Connection,
    project: &str,
    repo: &GitRepo,
    commits: &[crate::git::CommitInfo],
) -> Result<()> {
    for commit in commits.iter().rev() {
        let set = if commit.parents.is_empty() {
            diff::diff_root(Some(db), repo, &commit.id)?
        } else {
            diff::diff_refs(Some(db), repo, &commit.parents[0], &commit.id)?
        };
        for file in set.files {
            for change in file.changes {
                record_change(
                    db,
                    project,
                    &commit.id,
                    commit.timestamp,
                    &commit.subject,
                    &change,
                    &file.path,
                )?;
            }
        }
    }
    Ok(())
}

fn reachable(commits: &[crate::git::CommitInfo]) -> std::collections::BTreeSet<String> {
    commits.iter().map(|c| c.id.clone()).collect()
}

pub fn index(db: &Connection, project: &str) -> Result<HistoryReport> {
    ensure(db)?;
    let repo = GitRepo::open(project)?;
    let commits = repo.history("HEAD", HISTORY_LIMIT)?;
    if commits.is_empty() {
        return Ok(HistoryReport {
            symbol: String::new(),
            floor: None,
            tip: None,
            events: Vec::new(),
        });
    }
    let tip = commits[0].id.clone();
    let stored: Option<(Option<String>, Option<String>)> = db
        .query_row(
            "SELECT floor_commit, tip_commit FROM code_history_cursor WHERE project=?",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let stored_tip = stored.as_ref().and_then(|(_, tip)| tip.clone());
    let rebuild = match stored_tip.as_deref() {
        Some(prev) if prev == tip => {
            return Ok(HistoryReport {
                symbol: String::new(),
                floor: stored.and_then(|(floor, _)| floor),
                tip: Some(tip),
                events: Vec::new(),
            });
        }
        Some(prev) => !matches!(repo.is_ancestor(prev, &tip), Ok(true)),
        None => true,
    };
    if rebuild {
        db.execute("DELETE FROM code_entity_rev WHERE project=?", [project])?;
        index_commits(db, project, &repo, &commits)?;
    } else if let Some(prev) = stored_tip.as_deref() {
        let fresh: Vec<_> = commits
            .iter()
            .take_while(|commit| commit.id != prev)
            .cloned()
            .collect();
        index_commits(db, project, &repo, &fresh)?;
        let live = reachable(&commits);
        let mut stmt =
            db.prepare("SELECT DISTINCT commit_id FROM code_entity_rev WHERE project=?")?;
        let known = stmt
            .query_map([project], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for commit in known {
            if !live.contains(&commit) {
                db.execute(
                    "DELETE FROM code_entity_rev WHERE project=? AND commit_id=?",
                    params![project, commit],
                )?;
            }
        }
    }
    let floor = commits.last().map(|c| c.id.clone());
    db.execute(
        "INSERT INTO code_history_cursor(project,floor_commit,tip_commit,indexed_at)
         VALUES(?1,?2,?3,strftime('%s','now'))
         ON CONFLICT(project) DO UPDATE SET
           floor_commit=excluded.floor_commit,
           tip_commit=excluded.tip_commit,
           indexed_at=excluded.indexed_at",
        params![project, floor, tip],
    )?;
    Ok(HistoryReport {
        symbol: String::new(),
        floor,
        tip: Some(tip),
        events: Vec::new(),
    })
}

pub fn query(db: &Connection, project: &str, symbol: &str) -> Result<HistoryReport> {
    ensure(db)?;
    let cursor: Option<(Option<String>, Option<String>)> = db
        .query_row(
            "SELECT floor_commit, tip_commit FROM code_history_cursor WHERE project=?",
            [project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (floor, tip) = cursor.unwrap_or((None, None));
    let mut names = vec![symbol.to_owned()];
    let mut events = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(current) = names.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        let mut stmt = db.prepare(
            "SELECT commit_id,kind,path,name,old_name,old_path,stable_id,timestamp,subject
             FROM code_entity_rev
             WHERE project=?1 AND (name=?2 OR old_name=?2 OR stable_id=?2 OR name GLOB ?3 OR name GLOB ?4)
             ORDER BY timestamp ASC, commit_id ASC, kind ASC",
        )?;
        let colon = format!("*::{current}");
        let dot = format!("*.{current}");
        let rows = stmt.query_map(params![project, current, colon, dot], |r| {
            let stable: String = r.get(6)?;
            Ok(HistoryEvent {
                commit: r.get(0)?,
                kind: r.get(1)?,
                path: r.get(2)?,
                name: r.get(3)?,
                old_name: r.get(4)?,
                old_path: r.get(5)?,
                stable_id: if stable.is_empty() {
                    None
                } else {
                    Some(stable)
                },
                timestamp: r.get(7)?,
                subject: r.get(8)?,
            })
        })?;
        for event in rows {
            let event = event?;
            if matches!(event.kind.as_str(), "renamed" | "moved") {
                names.push(event.name.clone());
                if let Some(old) = &event.old_name {
                    names.push(old.clone());
                }
            }
            events.push(event);
        }
    }
    events.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then(a.commit.cmp(&b.commit))
            .then(a.kind.cmp(&b.kind))
    });
    events.dedup_by(|a, b| {
        a.commit == b.commit && a.kind == b.kind && a.name == b.name && a.path == b.path
    });
    Ok(HistoryReport {
        symbol: symbol.to_owned(),
        floor,
        tip,
        events,
    })
}

impl CodeIndex<'_> {
    pub fn index_history(&self) -> Result<HistoryReport> {
        index(self.db, self.project)
    }

    pub fn symbol_history(&self, symbol: &str) -> Result<HistoryReport> {
        let tip = GitRepo::open(self.project)
            .ok()
            .and_then(|repo| repo.resolve("HEAD").ok());
        let indexed_tip: Option<String> = self
            .db
            .query_row(
                "SELECT tip_commit FROM code_history_cursor WHERE project=?",
                [self.project],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if indexed_tip.as_deref() != tip.as_deref() {
            index(self.db, self.project)?;
        }
        query(self.db, self.project, symbol)
    }
}
