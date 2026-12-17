//! Human-only navigation across projects already present in this database.
use crate::{Center, domain::query, store::GLOBAL};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Filter {
    Personal,
    Highlights,
    Pending,
    Active,
    Records,
}

#[derive(Serialize)]
struct Project {
    id: i64,
    name: String,
    path: String,
    records: i64,
    available: bool,
}

pub(super) struct Library {
    pub db: Connection,
    pub home: PathBuf,
    pub initial: Option<i64>,
}

impl Library {
    pub fn new(db: Connection, home: PathBuf, initial: Option<&str>) -> Result<Self> {
        let mut lib = Self {
            db,
            home,
            initial: None,
        };
        if let Some(path) = initial {
            lib.initial = Some(lib.remember(path)?)
        }
        Ok(lib)
    }
    fn remember(&self, path: &str) -> Result<i64> {
        Ok(self.db.query_row("INSERT INTO workspace(path,opened) VALUES(?1,(SELECT coalesce(max(opened),0)+1 FROM workspace))
            ON CONFLICT(path) DO UPDATE SET opened=excluded.opened RETURNING id",[path],|r|r.get(0))?)
    }
    pub fn open(&self, path: &str) -> Result<i64> {
        let path = path
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(path), |p| self.home.join(p));
        ensure!(
            path.is_absolute(),
            "请输入文件夹的绝对路径或以 ~/ 开头的路径"
        );
        self.remember(
            &Center::directory(&path).context("无法打开这个文件夹，请检查路径和访问权限")?,
        )
    }
    pub fn path(&self, id: i64) -> Result<String> {
        self.db
            .query_row("SELECT path FROM workspace WHERE id=?", [id], |r| r.get(0))
            .context("项目不存在，请从全部项目重新打开")
    }
    pub fn projects(&self) -> Result<Value> {
        // Existing CLI databases predate folder navigation. Include later CLI imports as well.
        self.db.execute(
            "INSERT OR IGNORE INTO workspace(path) SELECT DISTINCT project FROM memory",
            [],
        )?;
        let mut stmt=self.db.prepare("SELECT id,path,(SELECT count(*) FROM memory m WHERE m.project=w.path AND EXISTS(SELECT 1 FROM evidence e WHERE e.memory_id=m.id AND e.live AND e.path!='proposal')) FROM workspace w ORDER BY opened DESC,path")?;
        let projects = stmt
            .query_map([], |r| {
                let path: String = r.get(1)?;
                let dir = Path::new(&path);
                let name = dir
                    .file_name()
                    .unwrap_or(dir.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                Ok(Project {
                    id: r.get(0)?,
                    name,
                    available: dir.is_dir(),
                    path,
                    records: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"projects":projects}))
    }

    pub fn browse(&self, filter: Filter, search: &str, offset: u32, now: i64) -> Result<Value> {
        let term = (!search.trim().is_empty())
            .then(|| query(search))
            .transpose()?;
        let current = "(s.status='active' OR (b.rank IS NOT NULL AND s.status='pending'))";
        let condition = match filter {
            Filter::Personal => "s.status='active' AND s.id IN(SELECT memory_id FROM personal_pin)",
            Filter::Highlights => current,
            Filter::Pending => "s.status='pending' AND b.rank IS NOT NULL",
            Filter::Active => "s.status='active'",
            Filter::Records => "1",
        };
        let group_pairs = term.is_none() && matches!(filter, Filter::Highlights | Filter::Pending);
        let mut stmt=self.db.prepare(&format!("{GLOBAL}
            SELECT w.id,s.id,b.title,CASE WHEN ?5 AND s.status='pending' AND b.peer IS NOT NULL THEN b.reason ELSE substr(s.content,1,280) END,s.status,b.peer,s.sources
            FROM scoped s JOIN workspace w ON w.path=s.project LEFT JOIN brief_item b ON b.id=s.id
            WHERE {condition} AND (NOT ?5 OR b.peer IS NULL OR s.id<b.peer OR NOT EXISTS(SELECT 1 FROM memory other WHERE other.id=b.peer AND other.state='pending')) AND (?1 IS NULL OR s.id IN (SELECT rowid FROM terms WHERE terms MATCH ?1)
            OR instr(lower(b.title),lower(?3))>0)
            ORDER BY s.observed_at DESC, w.id,b.rank IS NULL,b.rank,s.id DESC LIMIT 31 OFFSET ?4"))?;
        let mut items=stmt.query_map(params![term,now,search.trim(),offset,group_pairs],|r|Ok(json!({
            "project":r.get::<_,i64>(0)?,"id":r.get::<_,i64>(1)?,"title":r.get::<_,Option<String>>(2)?,
            "content":r.get::<_,String>(3)?,"state":r.get::<_,String>(4)?,"peer":r.get::<_,Option<i64>>(5)?,
            "sources":r.get::<_,i64>(6)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let more = items.len() > 30;
        items.truncate(30);
        Ok(json!({"items":items,"more":more}))
    }
}
