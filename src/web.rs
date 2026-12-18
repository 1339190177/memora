//! Memora local workspace.
//! The loopback workbench is the human review surface. MCP has no access to this API.
mod agents;
mod chat;
mod chat_dock;
mod connect;
mod context;
mod indexing;
#[cfg(feature = "jev")]
pub(crate) use indexing::translate::Translator;
mod library;
pub mod models;
pub mod native;
mod sync;
use crate::{
    Center, Kind, Review, State,
    domain::query,
    store::{SCOPED, memory, name},
};
use anyhow::Context as _;
use anyhow::{Result, ensure};
use library::{Filter, Library};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::{collections::HashMap, path::PathBuf};
use std::{
    io::Read,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server};

fn search_scores(
    db: &rusqlite::Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> (&'static str, Option<HashMap<i64, f32>>) {
    if task.trim().is_empty() {
        return ("", Some(HashMap::new()));
    }
    let scores = crate::embedding::scores(db, project, task, now, mixed);
    let metric = match &scores {
        Ok(s) if !s.is_empty() => "混合检索",
        Ok(_) => "词项检索",
        Err(_) => "向量服务离线 · 词项检索",
    };
    (metric, scores.ok())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Dock {
        dock: Option<chat_dock::ChatDock>,
        event: Option<chat_dock::ChatDockEvent>,
        wide: bool,
    },
    Chat {
        agent: Option<String>,
        action: chat::Action,
    },
    Feedback {
        id: i64,
        value: i32,
    },
    Pin {
        id: i64,
        pinned: bool,
    },
    Timeline,
    Projects,
    RecentProjects,
    Models {
        request: models::Action,
    },
    Connection {
        client: connect::Client,
        install: bool,
    },
    SyncSettings {
        minutes: Option<i64>,
    },
    ModelStatus {
        settings: Option<crate::models::Settings>,
    },
    ScanAndOrganize,
    AutoSettings {
        enabled: bool,
    },
    #[serde(skip)]
    AutoOrganize,
    OpenFolder {
        path: String,
    },
    Browse {
        filter: Filter,
        search: String,
        offset: u32,
    },
    Scan,
    Brief,
    Revise {
        id: i64,
        content: String,
    },
    Adopt {
        ids: Vec<i64>,
    },
    Embed,
    Consolidate,
    Progress,
    CodeStatus {
        #[serde(default)]
        activate: bool,
    },
    CodeSearch {
        query: String,
        limit: Option<usize>,
        #[serde(default)]
        lexical: bool,
        #[serde(default)]
        bilingual: bool,
    },
    CodeExpand {
        ticket: u64,
    },
    Inbox {
        state: Option<State>,
        kind: Option<Kind>,
        agent: Option<String>,
        search: String,
        offset: u32,
    },
    Sessions {
        search: String,
        agent: Option<String>,
        kind: Option<Kind>,
        offset: u32,
    },
    Detail {
        id: i64,
        occurrence: Option<i64>,
    },
    Review {
        id: i64,
        action: Review,
    },
    Suggest {
        ids: Vec<i64>,
        content: String,
        replaces: Option<i64>,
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
            Command::Feedback { id, value } => {
                ensure!(
                    (-1..=1).contains(&value)
                        && self.explain(id, now)?.memory.state == State::Active,
                    "只可评价已采纳的记忆"
                );
                self.connection().execute("INSERT INTO recall_hint(memory_id,feedback) VALUES(?,?) ON CONFLICT(memory_id) DO UPDATE SET feedback=excluded.feedback",params![id,value])?;
                json!({})
            }
            Command::Pin { id, pinned } => {
                let m = self.explain(id, now)?.memory;
                ensure!(!pinned || m.state == State::Active, "只可收藏已采纳的记忆");
                self.connection().execute(
                    if pinned {
                        "INSERT OR IGNORE INTO personal_pin VALUES(?)"
                    } else {
                        "DELETE FROM personal_pin WHERE memory_id=?"
                    },
                    [id],
                )?;
                json!({})
            }
            Command::Timeline => {
                let mut stmt=self.connection().prepare("SELECT a.memory_id,a.at,a.action,b.title,substr(m.content,1,160),m.replaces FROM audit a JOIN memory m ON m.id=a.memory_id LEFT JOIN brief_item b ON b.id=m.id WHERE m.project=? AND (a.action!='proposed' OR b.id IS NOT NULL OR EXISTS(SELECT 1 FROM support WHERE summary=m.id)) ORDER BY a.at DESC,a.rowid DESC LIMIT 120")?;
                let events=stmt.query_map([self.project()],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"at":r.get::<_,i64>(1)?,"action":r.get::<_,String>(2)?,"title":r.get::<_,Option<String>>(3)?,"content":r.get::<_,String>(4)?,"replaces":r.get::<_,Option<i64>>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
                json!({"events":events})
            }
            Command::Brief => {
                let run = self
                    .connection()
                    .query_row(
                        "SELECT model,at,report FROM brief_run WHERE project=?",
                        [self.project()],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        },
                    )
                    .optional()?;
                let mut notes = vec![];
                // Direct approvals and manually distilled summaries have no brief_item.
                // Keep model-only actions restricted to ranked suggestions.
                let mut stmt = self.connection().prepare(&format!(
                    "{SCOPED}
                    SELECT s.id,s.kind,s.content,s.topic,s.status,s.observed_at,s.valid_from,
                           s.valid_until,s.replaces,s.sources,b.title,b.peer,b.reason,
                           coalesce(h.feedback,0),p.memory_id IS NOT NULL,b.rank IS NOT NULL
                    FROM scoped s LEFT JOIN brief_item b ON b.id=s.id
                    LEFT JOIN recall_hint h ON h.memory_id=s.id
                    LEFT JOIN personal_pin p ON p.memory_id=s.id
                    WHERE b.rank IS NOT NULL OR s.state='active'
                       OR (b.id IS NULL AND EXISTS(SELECT 1 FROM support WHERE summary=s.id))
                    ORDER BY b.rank IS NULL,b.rank,s.id DESC"
                ))?;
                let mut sources = self.connection().prepare(
                    "SELECT observation FROM support WHERE summary=? ORDER BY observation",
                )?;
                let mut rows = stmt.query(params![self.project(), now])?;
                while let Some(r) = rows.next()? {
                    let m = memory(r)?;
                    let ids = sources
                        .query_map([m.id], |r| r.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    notes.push(json!({
                        "memory":m, "title":r.get::<_,Option<String>>(10)?,
                        "peer":r.get::<_,Option<i64>>(11)?, "reason":r.get::<_,Option<String>>(12)?,
                        "feedback":r.get::<_,i32>(13)?, "pinned":r.get::<_,bool>(14)?,
                        "ranked":r.get::<_,bool>(15)?, "sources":ids
                    }));
                }
                let stats = if let Some((model, at, raw)) = run {
                    json!({"model":model,"at":at,"report":serde_json::from_str::<crate::reflection::Report>(&raw)?})
                } else {
                    Value::Null
                };
                json!({"notes":notes,"run":stats,"project":Path::new(self.project()).file_name().unwrap_or_default().to_string_lossy()})
            }
            Command::Revise { id, content } => json!({"id":self.revise(id,content,now)?}),
            Command::Adopt { ids } => {
                self.adopt(ids, now)?;
                json!({})
            }
            Command::Embed
            | Command::Consolidate
            | Command::CodeStatus { .. }
            | Command::CodeSearch { .. }
            | Command::CodeExpand { .. }
            | Command::Progress
            | Command::Scan
            | Command::SyncSettings { .. }
            | Command::Connection { .. }
            | Command::Models { .. }
            | Command::RecentProjects
            | Command::ModelStatus { .. }
            | Command::AutoSettings { .. }
            | Command::AutoOrganize
            | Command::ScanAndOrganize
            | Command::Projects
            | Command::OpenFolder { .. }
            | Command::Chat { .. }
            | Command::Dock { .. }
            | Command::Browse { .. } => unreachable!(),
            Command::Inbox {
                state,
                kind,
                agent,
                search,
                offset,
            } => {
                let (metric, scores) = search_scores(
                    self.connection(),
                    self.project(),
                    &search,
                    now,
                    state != Some(State::Active),
                );
                let embedding_offline = scores.is_none();
                let scores = scores.unwrap_or_default();
                let neighbors = serde_json::to_string(
                    &crate::retrieval::Neighbors::load(self.connection(), self.project(), &scores)?
                        .ids,
                )?;
                let terms = (!search.trim().is_empty())
                    .then(|| query(&search))
                    .transpose()?;
                let filter="WHERE (?3 IS NULL OR status=?3)
                    AND (?4 IS NULL OR kind=?4)
                    AND (?5 IS NULL OR EXISTS(SELECT 1 FROM evidence e WHERE e.agent=?5 AND
                        (e.memory_id=scoped.id OR e.memory_id IN (SELECT observation FROM support WHERE summary=scoped.id))))
                    AND (?6 IS NULL OR id IN (SELECT rowid FROM terms WHERE terms MATCH ?6) OR id IN (SELECT value FROM json_each(?7)))";
                let args = params![
                    self.project(),
                    now,
                    state.map(name),
                    kind.map(name),
                    agent,
                    terms,
                    neighbors
                ];
                let mut total: i64 = self.connection().query_row(
                    &format!("{SCOPED} SELECT count(*) FROM scoped {filter}"),
                    args,
                    |r| r.get(0),
                )?;
                let sql=format!("{SCOPED}
                    SELECT id,kind,substr(content,1,480),topic,status,observed_at,valid_from,valid_until,replaces,sources,
                    (SELECT group_concat(DISTINCT agent) FROM evidence e WHERE e.memory_id=scoped.id
                       OR e.memory_id IN (SELECT observation FROM support WHERE summary=scoped.id)),
                    (SELECT max(event_time) FROM evidence e WHERE e.memory_id=scoped.id),
                    EXISTS(SELECT 1 FROM support WHERE summary=scoped.id) AS summary,
                    EXISTS(SELECT 1 FROM evidence e WHERE e.memory_id=scoped.id AND path!='proposal' AND live)
                    FROM scoped {filter}
                    ORDER BY coalesce((SELECT key FROM json_each(?7) WHERE value=scoped.id),64),summary DESC,topic IS NOT NULL DESC,
                     row_number() OVER (PARTITION BY kind ORDER BY length(content) BETWEEN 48 AND 450 DESC,id DESC),
                     CASE kind WHEN 'preference' THEN 0 WHEN 'decision' THEN 1 WHEN 'semantic' THEN 2
                     WHEN 'procedural' THEN 3 WHEN 'constraint' THEN 4 ELSE 5 END, id DESC LIMIT 40 OFFSET {offset}");
                let mut items = self
                    .connection()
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
                let mut rerank = crate::rerank::Rerank::default();
                let ranked_search = matches!(state, None | Some(State::Active | State::Pending));
                if ranked_search && embedding_offline {
                    items.truncate(crate::rerank::LIMIT);
                    total = items.len() as i64;
                } else if ranked_search && !scores.is_empty() {
                    let candidates = items
                        .iter()
                        .filter(|e| matches!(e.item.state, State::Pending | State::Active))
                        .map(|e| e.item.clone())
                        .collect();
                    let selected = rerank.select(self.connection(), &search, candidates);
                    items = selected
                        .into_iter()
                        .filter_map(|m| {
                            let index = items.iter().position(|e| e.item.id == m.id)?;
                            Some(items.swap_remove(index))
                        })
                        .collect();
                    total = items.len() as i64;
                }
                for entry in &mut items {
                    entry.item.content = entry.item.content.chars().take(240).collect();
                }
                let metric = if rerank.offline() {
                    "重排离线 · 前三条"
                } else if rerank.relevance.is_empty() {
                    metric
                } else {
                    "本机重排"
                };
                json!({"project":Path::new(self.project()).file_name().unwrap_or_default().to_string_lossy(),
                       "metric":metric,"items":items,"total":total,"agents":self.counts()?})
            }
            Command::Sessions {
                search,
                agent,
                kind,
                offset,
            } => {
                let page = self.engine().search_sessions(
                    &crate::session::SessionQuery {
                        query: &search,
                        agent: agent.as_deref(),
                        kind,
                        offset,
                        limit: 40,
                    },
                    now,
                )?;
                let metric = match page.mode {
                    memora_context::RetrievalMode::Hybrid => "会话 · 混合检索",
                    memora_context::RetrievalMode::EmbeddingOffline => "会话 · 词项回退",
                    _ => "历史会话",
                };
                json!({"items":page.items,"total":page.total,"metric":metric,"agents":self.counts()?})
            }
            Command::Detail { id, occurrence } => {
                let mut detail = serde_json::to_value(self.explain(id, now)?)?;
                if let Some(key) = occurrence {
                    let window = self.engine().session_window(key, 3, 4)?;
                    ensure!(
                        window.messages[window.matched].id == id,
                        "会话记录已更新，请重新搜索"
                    );
                    detail["session"] = serde_json::to_value(window)?;
                }
                detail
            }
            Command::Review { id, action } => json!({"state":self.review(id,action,"local",now)?}),
            Command::Suggest {
                ids,
                content,
                replaces,
            } => json!({"id":self.suggest(ids,content,replaces,now)?}),
            Command::Distill { ids, content, kind } => {
                json!({"id":self.distill("local",ids,content,kind,now)?})
            }
            Command::Lab {
                task,
                budget,
                trial,
            } => {
                ensure!(budget <= 32768, "budget exceeds MCP limit");
                let request = crate::ContextRequest::new(task, budget);
                let inspection = self.engine().simulate(&request, &trial, now)?;
                use memora_context::RetrievalMode;
                let metric = match inspection.actual.mode {
                    RetrievalMode::Lexical => "词项检索",
                    RetrievalMode::Hybrid => "本机重排",
                    RetrievalMode::EmbeddingOffline => "向量服务离线 · 词项检索",
                    RetrievalMode::RerankOffline => "重排离线 · 前三条",
                };
                let mut results = inspection.results;
                let mut sources = self.connection().prepare(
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
                json!({"metric":metric,"relevance":inspection.relevance,"similarity":inspection.similarity,
                   "actual":inspection.actual.context,"preview":inspection.preview,"trace":inspection.actual.candidates,
                   "results":results,"agents":agents,"cost":cost})
            }
        })
    }
}

#[derive(Default, Clone, Serialize)]
struct Progress {
    running: bool,
    automatic: bool,
    scanning: bool,
    embedding: bool,
    translating: bool,
    unchanged: bool,
    scanned: Option<usize>,
    done: usize,
    total: usize,
    error: Option<String>,
}
pub struct Workbench {
    pub models: Arc<Mutex<models::Models>>,
    providers: Vec<agents::Provider>,
    chats: HashMap<(i64, String), chat::Chat>,
    jobs: HashMap<i64, Arc<Mutex<Progress>>>,
    indexing: indexing::Indexing,
    translator: Option<indexing::translate::Translator>,
    library: Library,
    current: Option<Center>,
    server: Server,
    origin: String,
    key: String,
}
impl Workbench {
    pub fn bind(center: Center, port: u16) -> Result<Self> {
        let home = std::env::home_dir().context("no home")?;
        let (db, project) = center.0.into_parts();
        Self::listen(Library::new(db, home, Some(&project))?, port)
    }
    pub fn open(db: PathBuf, home: PathBuf, project: Option<PathBuf>, port: u16) -> Result<Self> {
        let initial = project
            .as_deref()
            .map(crate::MemoryStore::directory)
            .transpose()?;
        Self::listen(
            Library::new(crate::MemoryStore::database(db)?, home, initial.as_deref())?,
            port,
        )
    }
    fn listen(mut library: Library, port: u16) -> Result<Self> {
        let server = Server::http(("127.0.0.1", port)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let origin = format!("http://{}", server.server_addr());
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
        let key = blake3::hash(&bytes).to_hex().to_string();
        let models = Arc::new(Mutex::new(models::Models::load(
            &library.home,
            &library.db,
        )?));
        // Source writes can be large. Keep the project list and other readers
        // available on the previous committed snapshot while indexing.
        library.db.pragma_update(None, "journal_mode", "WAL")?;
        let indexing = indexing::Indexing::new(&mut library, &models)?;
        Ok(Self {
            indexing,
            translator: indexing::translate::Translator::configured(),
            library,
            current: None,
            models,
            providers: agents::discover(),
            chats: Default::default(),
            jobs: Default::default(),
            server,
            origin,
            key,
        })
    }
    pub fn url(&self) -> String {
        format!("{}/#{}", self.origin, self.key)
    }
    pub fn run(mut self) {
        let mut tick = std::time::Instant::now();
        loop {
            if std::time::Instant::now() >= tick {
                let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64;
                if let Err(err) = self.tick(now) {
                    eprintln!("Memora background sync: {err}");
                }
                tick = std::time::Instant::now() + std::time::Duration::from_secs(2);
            }
            let mut req = match self
                .server
                .recv_timeout(tick.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(Some(req)) => req,
                Ok(None) => continue,
                Err(_) => break,
            };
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
    fn dispatch(&mut self, cmd: Command, scope: Option<i64>, now: i64) -> Result<Value> {
        let _foreground = matches!(
            cmd,
            Command::Inbox { .. }
                | Command::Sessions { .. }
                | Command::Lab { .. }
                | Command::Chat {
                    action: chat::Action::Ask { .. },
                    ..
                }
        )
        .then(indexing::foreground);
        match cmd {
            Command::Dock { dock, event, wide } => {
                let mut next = dock.unwrap_or_else(|| chat_dock::ChatDock::new(false));
                if let Some(event) = event {
                    next = next.apply(event)
                }
                return Ok(
                    json!({"dock":next,"view":next.effective(chat_dock::DockFit{side_panel:wide,overlay:true})}),
                );
            }
            Command::Chat { agent, action } => {
                let id = scope.or(self.library.initial).unwrap_or(0);
                let available: Vec<_> = self
                    .providers
                    .iter()
                    .filter(|p| id != 0 || !p.external)
                    .collect();
                let provider = available
                    .iter()
                    .copied()
                    .find(|p| agent.as_ref().is_none_or(|a| a == &p.id))
                    .context("该 Agent 在当前范围不可用")?;
                let chat = self.chats.entry((id, provider.id.clone())).or_default();
                match action {
                    chat::Action::Ask {
                        question,
                        reference,
                        scope,
                    } => {
                        ensure!(
                            !provider.external
                                || (reference.is_none() && scope == context::Scope::Off),
                            "外部 Agent 不接收记忆"
                        );
                        let cwd = if id == 0 {
                            self.library.home.clone()
                        } else {
                            PathBuf::from(self.library.path(id)?)
                        };
                        let attachment =
                            self.library.context(id, scope, &question, reference, now)?;
                        chat.ask(
                            cwd,
                            question,
                            attachment,
                            provider.clone(),
                            crate::models::Settings::read(&self.library.db)?,
                        )?;
                    }
                    chat::Action::Save => {
                        ensure!(!provider.external, "仅可保存本机对话");
                        let (title, turns) = chat.saved()?;
                        self.library.db.execute("INSERT INTO saved_chat(workspace_id,agent,at,title,turns) VALUES(?,?,?,?,?)",params![id,provider.id,now,title,turns])?;
                    }
                    chat::Action::History => {
                        let mut stmt=self.library.db.prepare("SELECT id,title,at FROM saved_chat WHERE workspace_id=? AND agent=? ORDER BY id DESC")?;
                        let sessions=stmt.query_map(params![id,provider.id],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
                        return Ok(json!({"sessions":sessions}));
                    }
                    chat::Action::Restore { id: key } => {
                        ensure!(!provider.external, "仅可恢复本机对话");
                        let turns:String=self.library.db.query_row("SELECT turns FROM saved_chat WHERE id=? AND workspace_id=? AND agent=?",params![key,id,provider.id],|r|r.get(0))?;
                        chat.restore(&turns)?;
                    }
                    chat::Action::Delete { id: key } => {
                        self.library.db.execute(
                            "DELETE FROM saved_chat WHERE id=? AND workspace_id=? AND agent=?",
                            params![key, id, provider.id],
                        )?;
                    }
                    chat::Action::Configure { model, value } => {
                        ensure!(!model || provider.external, "本机模式使用指定的本地模型");
                        chat.configure(model, value)?;
                    }
                    chat::Action::Stop => chat.stop(),
                    chat::Action::Clear => {
                        chat.stop();
                        *chat = Default::default();
                    }
                    chat::Action::Read => {}
                }
                return Ok(
                    json!({"chat":chat.snapshot(),"external":provider.external,"agent":provider.id,"agents":self.providers}),
                );
            }
            Command::Models { request } => {
                return self
                    .models
                    .lock()
                    .unwrap()
                    .handle(&self.library.db, request);
            }
            Command::RecentProjects => {
                return Ok(json!({"folders":library::recent_projects(&self.library.home)}));
            }
            Command::ModelStatus { settings } => {
                if let Some(settings) = settings {
                    settings.save(&self.library.db)?;
                }
                let settings = crate::models::Settings::read(&self.library.db)?;
                return Ok(crate::models::status(&settings));
            }
            Command::Projects => {
                let mut catalog = self.library.projects()?;
                catalog["initial"] = json!(self.library.initial);
                return Ok(catalog);
            }
            Command::OpenFolder { path } => {
                let id = self.library.open(&path)?;
                if let Some(mt) = &mut self.translator {
                    mt.cancel();
                }
                self.indexing.activate(id, self.library.path(id)?)?;
                return Ok(json!({"id":id}));
            }
            Command::Browse {
                filter,
                search,
                offset,
            } => return self.library.browse(filter, &search, offset, now),
            _ => {}
        }
        let id = scope.or(self.library.initial).context("请先选择一个项目")?;
        let project = self.library.path(id)?;
        if let Command::CodeExpand { ticket } = cmd {
            self.indexing.matrix(id)?;
            let Some((text, first, limit, until)) = self
                .translator
                .as_mut()
                .and_then(|mt| mt.finish(id, ticket))
            else {
                return Ok(json!({"expanded":false}));
            };
            let engine = crate::ContextEngine::new(&self.library.db, &project);
            let index = engine.code_index();
            let mut timer = crate::code::IndexTimer::start();
            let english = index.search(&text, limit.max(12), false, &[])?;
            let result = index.bilingual(first, english, limit)?;
            timer.lap("query.expand", result.hits.len());
            if std::time::Instant::now() > until {
                return Ok(json!({"expanded":false}));
            }
            let mut data = serde_json::to_value(result)?;
            data["expanded"] = json!(true);
            return Ok(data);
        }
        if let Command::CodeSearch {
            query,
            limit,
            lexical,
            bilingual,
        } = cmd
        {
            let _fixed = (!self.indexing.adaptive).then(indexing::foreground);
            let encode = |port, text: &str| self.indexing.encode(&self.models, port, text);
            let engine = crate::ContextEngine::new(&self.library.db, &project);
            let mut index = engine.code_index().with_cache(self.indexing.matrix(id)?);
            if self.indexing.adaptive {
                index = index.with_query_encoder(&encode);
            }
            let limit = limit.unwrap_or(8);
            let ticket = if bilingual && limit > 1 && limit <= 50 {
                self.translator.as_mut().and_then(|mt| mt.start(&query))
            } else {
                None
            };
            let results = index.search(&query, limit, !lexical, &[])?;
            let mut data = serde_json::to_value(&results)?;
            if let (Some(mt), Some(ticket)) = (&mut self.translator, ticket)
                && !results.literal_only
                && !results
                    .hits
                    .first()
                    .is_some_and(|h| h.location.name.rsplit("::").next() == Some(query.trim()))
            {
                data["ticket"] = json!(mt.save(id, ticket, results, limit));
            }
            return Ok(data);
        }
        if let Command::CodeStatus { activate } = cmd {
            if activate {
                if let Some(mt) = &mut self.translator {
                    mt.cancel();
                }
                self.indexing.activate(id, project)?;
            }
            return self.indexing.status(id);
        }
        let progress = self.jobs.entry(id).or_default().clone();
        match cmd {
            Command::AutoSettings { enabled } => self.set_auto(id, enabled, now),
            Command::SyncSettings { minutes } => self.sync_settings(id, minutes, now),
            Command::Connection { client, install } => {
                client.setup(&self.library, &project, install)
            }
            Command::Progress => Ok(serde_json::to_value(progress.lock().unwrap().clone())?),
            Command::AutoOrganize
            | Command::Embed
            | Command::Consolidate
            | Command::Scan
            | Command::ScanAndOrganize => {
                let mut state = progress.lock().unwrap();
                if !state.running {
                    let path = self
                        .library
                        .db
                        .path()
                        .filter(|p| !p.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("需要本地数据库"))?
                        .to_owned();
                    let home = self.library.home.clone();
                    let embedding = matches!(cmd, Command::Embed);
                    let scanning = matches!(cmd, Command::Scan | Command::ScanAndOrganize);
                    let combined = matches!(cmd, Command::ScanAndOrganize);
                    let automatic = matches!(cmd, Command::AutoOrganize);
                    *state = Progress {
                        running: true,
                        automatic,
                        scanning,
                        embedding,
                        ..Progress::default()
                    };
                    let progress = progress.clone();
                    let writes = self.indexing.writes.clone();
                    let inference = (!matches!(cmd, Command::Scan)).then(indexing::foreground);
                    std::thread::spawn(move || {
                        let _foreground = inference;
                        let result =
                            writes.open(&path, project).and_then(|mut c| {
                                ensure!(
                                    crate::MemoryStore::directory(Path::new(c.project()))? == c.project(),
                                    "项目目录已变更"
                                );
                                if embedding {
                                    c.embed(false, now, |done, total| {
                                        let mut state = progress.lock().unwrap();
                                        state.done = done;
                                        state.total = total;
                                    })?;
                                    // A CLI-built English index opts this project into incremental refresh.
                                    let bilingual:bool=c.connection().query_row(
                                    "SELECT EXISTS(SELECT 1 FROM english_summary e JOIN memory m
                                     ON m.id=e.memory_id WHERE m.project=?)",
                                    [c.project()],|r|r.get(0))?;
                                    if bilingual {
                                        c.index_english(now, |done, total| {
                                            let mut state = progress.lock().unwrap();
                                            state.translating = true;
                                            state.done = done;
                                            state.total = total;
                                        })?;
                                    }
                                    return Ok(());
                                }
                                if scanning {
                                    let report = c.scan(&home, false, now)?;
                                    progress.lock().unwrap().scanned = Some(report.observations);
                                    c.connection().execute(
                                        "UPDATE project_sync SET checked_at=?, observations=?, withdrawn=?, failures=? WHERE workspace_id=?",
                                        params![now, report.observations as i64, report.withdrawn as i64, report.errors.len() as i64, id],
                                    )?;
                                    let changed = report.snapshots + report.appended + report.withdrawn + report.observations > 0;
                                    c.connection().execute("UPDATE auto_brief SET dirty=dirty OR ?1, failure=?2 WHERE workspace_id=?3",
                                        params![changed,(!report.errors.is_empty()).then_some("导入未完成，暂缓整理"),id])?;
                                    ensure!(
                                        report.errors.is_empty(),
                                        "有 {} 个来源未能导入，请检查文件权限",
                                        report.errors.len()
                                    );
                                    if !combined || (report.observations == 0 && !c.connection().query_row(
                                        "SELECT EXISTS(SELECT 1 FROM memory m JOIN evidence e ON e.memory_id=m.id WHERE m.project=? AND e.live AND e.path!='proposal')",
                                        [c.project()], |r| r.get::<_, bool>(0))?) {
                                        return Ok(());
                                    }
                                    progress.lock().unwrap().scanning = false;
                                }
                                // Automatic jobs only use the server managed by the workbench.
                                let port = automatic.then_some(18884);
                                let organized = c.consolidate_with_port(port, |done, total| {
                                    let mut state = progress.lock().unwrap();
                                    state.done = done;
                                    state.total = total;
                                });
                                if organized.is_ok() {
                                    c.connection().execute("UPDATE auto_brief SET dirty=0,completed=?,failure=NULL WHERE workspace_id=?",params![now,id])?;
                                } else if automatic {
                                    c.connection().execute("UPDATE auto_brief SET failure='整理失败，下一轮同步后重试' WHERE workspace_id=?",[id])?;
                                }
                                organized.map(|report| progress.lock().unwrap().unchanged = report.unchanged)
                            });
                        let mut state = progress.lock().unwrap();
                        state.running = false;
                        let translating = state.translating;
                        let scanning = state.scanning;
                        state.error = result.err().map(|e| {
                            if translating {return "向量已更新，英文索引未完成。请检查对话模型设置后重试。".into()}
                            if embedding{return "索引未完成，请检查模型设置中的向量服务。已完成的批次可复用。".into()}
                            if scanning {
                                return format!("导入未全部完成 · {e}");
                            }
                            match e.to_string().as_str() {
                                "无法连接模型服务" | "未找到指定模型" | "需要认证" => {
                                    "请检查模型设置，或进入资料库手动提炼。"
                                }
                                "no suitable observations" => {
                                    "没有可整理的记录。请先导入项目记录。"
                                }
                                _ => "本地整理未完成，上次结果仍然保留。请检查模型后重试。",
                            }
                            .into()
                        });
                    });
                }
                Ok(serde_json::to_value(state.clone())?)
            }
            _ => {
                if self.current.as_ref().is_none_or(|c| c.project() != project) {
                    let path = self
                        .library
                        .db
                        .path()
                        .filter(|p| !p.is_empty())
                        .context("需要本地数据库")?;
                    self.current = Some(self.indexing.writes.open(path, project)?);
                }
                self.current.as_mut().unwrap().handle(cmd, now)
            }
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
            (&Method::Get, "/memora.svg") => (
                200,
                "image/svg+xml",
                include_str!("../web/memora.svg").into(),
            ),
            (&Method::Get, "/app.js") => (
                200,
                "text/javascript; charset=utf-8",
                concat!(
                    include_str!("../web/app.js"),
                    "\n",
                    include_str!("../web/models.js"),
                    "\n",
                    include_str!("../web/brief.js"),
                    "\n",
                    include_str!("../web/connect.js"),
                    "\n",
                    include_str!("../web/settings.js"),
                    "\n",
                    include_str!("../web/library.js"),
                    "\n",
                    include_str!("../web/chat.js")
                )
                .into(),
            ),
            (&Method::Get, "/style.css") => (
                200,
                "text/css; charset=utf-8",
                concat!(
                    include_str!("../web/shell.css"),
                    "\n",
                    include_str!("../web/style.css"),
                    "\n",
                    include_str!("../web/brief.css"),
                    "\n",
                    include_str!("../web/connect.css"),
                    "\n",
                    include_str!("../web/library.css"),
                    "\n",
                    include_str!("../web/chat.css")
                )
                .into(),
            ),
            (&Method::Post, "/api") => {
                if header("X-Memora") != Some(self.key.as_str())
                    || header("Origin") != Some(&self.origin)
                {
                    return denied;
                }
                let Ok(scope) = header("X-Memora-Project")
                    .map(str::parse::<i64>)
                    .transpose()
                else {
                    return denied;
                };
                let Ok(cmd) = serde_json::from_reader(req.as_reader().take(256 * 1024)) else {
                    return (400, json, r#"{"error":"Invalid request"}"#.into());
                };
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                match self.dispatch(cmd, scope, now) {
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
        let brief = db.handle(Command::Brief, 4)?;
        assert!(brief["run"].is_null());
        assert_eq!(brief["notes"][0]["sources"], json!([source]));
        assert_eq!(brief["notes"][0]["ranked"], false);
        assert!(db.adopt(vec![summary], 4).is_err());
        db.review(summary, Review::Approve, "owner", 5)?;
        db.review(source, Review::Approve, "owner", 5)?;
        let brief = db.handle(Command::Brief, 5)?;
        let notes = brief["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|n| n["memory"]["state"] == "active"));
        db.review(source, Review::Revoke, "owner", 6)?;
        assert_eq!(
            db.handle(Command::Brief, 6)?["notes"][0]["memory"]["state"],
            "stale"
        );
        let mut second = Center::open(path, other.path())?;
        assert_eq!(second.handle(Command::Brief, 6)?["notes"], json!([]));
        assert_eq!(second.handle(inbox(), 4)?["total"], 0);
        assert!(
            second
                .handle(
                    Command::Detail {
                        id: summary,
                        occurrence: None
                    },
                    4
                )
                .is_err()
        );
        Ok(())
    }
}

#[cfg(test)]
mod navigation_tests;
