//! The loopback workbench is the human review surface. MCP has no access to this API.
use crate::{
    Center, Kind, Review, State,
    domain::query,
    store::{SCOPED, memory, name},
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Inbox {
        state: Option<State>,
        kind: Option<Kind>,
        agent: Option<String>,
        search: String,
        offset: u32,
    },
    Detail {
        id: i64,
    },
    Review {
        id: i64,
        action: Review,
    },
    Distill {
        ids: Vec<i64>,
        content: String,
        kind: Kind,
    },
    Lab {
        task: String,
        budget: usize,
        #[serde(default)]
        trial: Vec<i64>,
    },
}
#[derive(Serialize)]
struct Entry {
    #[serde(flatten)]
    item: crate::Memory,
    agents: Vec<String>,
    event_time: Option<String>,
    summary: bool,
    imported: bool,
}

impl Center {
    fn handle(&mut self, command: Command, now: i64) -> Result<Value> {
        Ok(match command {
            Command::Inbox {
                state,
                kind,
                agent,
                search,
                offset,
            } => {
                let search = (!search.trim().is_empty())
                    .then(|| query(&search))
                    .transpose()?;
                let filter="WHERE (?3 IS NULL OR status=?3)
                    AND (?4 IS NULL OR kind=?4)
                    AND (?5 IS NULL OR EXISTS(SELECT 1 FROM evidence e WHERE e.agent=?5 AND
                        (e.memory_id=scoped.id OR e.memory_id IN (SELECT observation FROM support WHERE summary=scoped.id))))
                    AND (?6 IS NULL OR id IN (SELECT rowid FROM terms WHERE terms MATCH ?6))";
                let args = params![
                    self.project,
                    now,
                    state.map(name),
                    kind.map(name),
                    agent,
                    search
                ];
                let total: i64 = self.db.query_row(
                    &format!("{SCOPED} SELECT count(*) FROM scoped {filter}"),
                    args,
                    |r| r.get(0),
                )?;
                let sql=format!("{SCOPED}
                    SELECT id,kind,substr(content,1,240),topic,status,observed_at,valid_from,valid_until,replaces,sources,
                    (SELECT group_concat(DISTINCT agent) FROM evidence e WHERE e.memory_id=scoped.id
                       OR e.memory_id IN (SELECT observation FROM support WHERE summary=scoped.id)),
                    (SELECT max(event_time) FROM evidence e WHERE e.memory_id=scoped.id),
                    EXISTS(SELECT 1 FROM support WHERE summary=scoped.id) AS summary,
                    EXISTS(SELECT 1 FROM evidence e WHERE e.memory_id=scoped.id AND path!='proposal' AND live)
                    FROM scoped {filter}
                    ORDER BY summary DESC,topic IS NOT NULL DESC,
                     row_number() OVER (PARTITION BY kind ORDER BY length(content) BETWEEN 48 AND 450 DESC,id DESC),
                     CASE kind WHEN 'preference' THEN 0 WHEN 'decision' THEN 1 WHEN 'semantic' THEN 2
                     WHEN 'procedural' THEN 3 WHEN 'constraint' THEN 4 ELSE 5 END, id DESC LIMIT 40 OFFSET {offset}");
                let items = self
                    .db
                    .prepare(&sql)?
                    .query_map(args, |r| {
                        Ok(Entry {
                            item: memory(r)?,
                            agents: r
                                .get::<_, Option<String>>(10)?
                                .map(|s| s.split(',').map(str::to_owned).collect())
                                .unwrap_or_default(),
                            event_time: r.get(11)?,
                            summary: r.get(12)?,
                            imported: r.get(13)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                json!({"project":Path::new(&self.project).file_name().unwrap_or_default().to_string_lossy(),
                       "items":items,"total":total,"agents":self.counts()?})
            }
            Command::Detail { id } => serde_json::to_value(self.explain(id, now)?)?,
            Command::Review { id, action } => json!({"state":self.review(id,action,"local",now)?}),
            Command::Distill { ids, content, kind } => {
                json!({"id":self.distill("local",ids,content,kind,now)?})
            }
            Command::Lab {
                task,
                budget,
                trial,
            } => {
                ensure!(budget <= 32768, "budget exceeds MCP limit");
                let eligible = self.search(Some(&task), Some(State::Active), 100, now)?;
                let actual = crate::Context::assemble(&eligible, budget);
                let mut matches = self.search(Some(&task), None, 100, now)?;
                let projected = crate::Context::trial(&eligible, &matches, &trial, budget);
                matches.retain(|m| m.state != State::Active);
                let mut results = eligible;
                results.extend(matches);
                let mut sources = self.db.prepare(
                    "SELECT DISTINCT agent FROM evidence WHERE memory_id=?1
                     OR memory_id IN (SELECT observation FROM support WHERE summary=?1) ORDER BY agent"
                )?;
                let mut agents = std::collections::BTreeMap::new();
                let mut cost = std::collections::BTreeMap::new();
                for m in &mut results {
                    let names = sources
                        .query_map([m.id], |row| row.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    agents.insert(m.id, names);
                    cost.insert(m.id, m.context_line().len());
                    m.content = m.content.chars().take(200).collect()
                }
                json!({"actual":actual,"preview":projected,"results":results,"agents":agents,"cost":cost})
            }
        })
    }
}

pub struct Workbench {
    center: Center,
    server: Server,
    origin: String,
    key: String,
}
impl Workbench {
    pub fn bind(center: Center, port: u16) -> Result<Self> {
        let server = Server::http(("127.0.0.1", port)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let origin = format!("http://{}", server.server_addr());
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
        let key = blake3::hash(&bytes).to_hex().to_string();
        Ok(Self {
            center,
            server,
            origin,
            key,
        })
    }
    pub fn url(&self) -> String {
        format!("{}/#{}", self.origin, self.key)
    }
    pub fn run(mut self) {
        while let Ok(mut req) = self.server.recv() {
            let (status, mime, body) = self.respond(&mut req);
            let mut response = Response::from_string(body).with_status_code(status);
            for (key, val) in [
                ("Content-Type", mime),
                ("Cache-Control", "no-store"),
                ("Referrer-Policy", "no-referrer"),
                ("X-Content-Type-Options", "nosniff"),
                (
                    "Content-Security-Policy",
                    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
                ),
            ] {
                response.add_header(Header::from_bytes(key, val).unwrap());
            }
            let _ = req.respond(response);
        }
    }
    fn respond(&mut self, req: &mut Request) -> (u16, &'static str, String) {
        let json = "application/json; charset=utf-8";
        let header = |key: &'static str| {
            req.headers()
                .iter()
                .find(|h| h.field.equiv(key))
                .map(|h| h.value.as_str())
        };
        let denied = (403, json, r#"{"error":"Access denied"}"#.to_owned());
        if header("Host") != self.origin.strip_prefix("http://") {
            return denied;
        }
        match (req.method(), req.url()) {
            (&Method::Get, "/") => (
                200,
                "text/html; charset=utf-8",
                include_str!("../web/index.html").into(),
            ),
            (&Method::Get, "/app.js") => (
                200,
                "text/javascript; charset=utf-8",
                include_str!("../web/app.js").into(),
            ),
            (&Method::Get, "/style.css") => (
                200,
                "text/css; charset=utf-8",
                concat!(
                    include_str!("../web/shell.css"),
                    "\n",
                    include_str!("../web/style.css")
                )
                .into(),
            ),
            (&Method::Post, "/api") => {
                if header("X-Memora") != Some(self.key.as_str())
                    || header("Origin") != Some(&self.origin)
                {
                    return denied;
                }
                let Ok(cmd) = serde_json::from_reader(req.as_reader().take(256 * 1024)) else {
                    return (400, json, r#"{"error":"Invalid request"}"#.into());
                };
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                match self.center.handle(cmd, now) {
                    Ok(result) => (200, json, result.to_string()),
                    Err(e) => (422, json, json!({"error":e.to_string()}).to_string()),
                }
            }
            _ => (404, json, "{}".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Proposal;

    #[test]
    fn trial_is_ranked_bounded_and_never_published() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Center::open(":memory:", dir.path())?;
        let mut ids = vec![];
        for label in ["approved", "candidate", "refused"] {
            ids.push(db.propose(
                "demo",
                Proposal {
                    kind: Kind::Decision,
                    content: format!("engine {label}"),
                    topic: None,
                    replaces: None,
                    valid_until: None,
                },
                1,
            )?);
        }
        db.review(ids[0], Review::Approve, "owner", 2)?;
        db.review(ids[2], Review::Reject, "owner", 2)?;
        let experiment = |budget| Command::Lab {
            task: "engine".into(),
            budget,
            trial: ids.clone(),
        };
        let result = db.handle(experiment(1000), 3)?;
        assert_eq!(
            result["actual"],
            serde_json::to_value(db.recall("engine", 1000, 3)?)?
        );
        assert_eq!(result["actual"]["selected"], json!([ids[0]]));
        assert_eq!(result["preview"]["selected"], json!([ids[1], ids[0]]));
        let small = db.handle(experiment(1), 3)?;
        assert_eq!(small["preview"]["over_budget"], json!([ids[1], ids[0]]));
        assert_eq!(db.explain(ids[1], 3)?.memory.state, State::Pending);
        Ok(())
    }

    #[test]
    fn inbox_filters_and_summary_provenance_share_project_scope() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let path = dir.path().join("local.db");
        std::fs::write(dir.path().join("AGENTS.md"), "Inspect engine logs")?;
        let mut db = Center::open(&path, dir.path())?;
        db.scan(dir.path(), false, 1)?;
        let inbox = || Command::Inbox {
            state: Some(State::Pending),
            kind: None,
            agent: Some("project".into()),
            search: "engine".into(),
            offset: 0,
        };
        let r = db.handle(inbox(), 2)?;
        let source = r["items"][0]["id"].as_i64().unwrap();
        let summary = db.distill(
            "owner",
            vec![source],
            "Check engine output".into(),
            Kind::Procedural,
            3,
        )?;
        let r = db.handle(inbox(), 4)?;
        assert_eq!(r["total"], 2);
        assert_eq!(r["items"][0]["id"], summary);
        assert_eq!(r["items"][0]["agents"], json!(["project"]));
        let mut second = Center::open(path, other.path())?;
        assert_eq!(second.handle(inbox(), 4)?["total"], 0);
        assert!(second.handle(Command::Detail { id: summary }, 4).is_err());
        Ok(())
    }
}
