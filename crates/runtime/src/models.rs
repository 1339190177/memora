//! Only the desktop file picker or the launching environment can supply executable paths.
mod gguf;
mod workers;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    fs::File,
    io::Read,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Copy, Hash, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Chat,
    Embed,
    Rerank,
}

impl Role {
    fn id(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Embed => "embed",
            Self::Rerank => "rerank",
        }
    }
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Chat => &["-c", "24576", "--reasoning", "off"],
            Self::Embed => &[
                "--embedding",
                "--pooling",
                "last",
                "-c",
                "8192",
                "-b",
                "8192",
                "-ub",
                "8192",
                "--alias",
                memora_memory::embedding::MODEL,
            ],
            Self::Rerank => &[
                "--reranking",
                "-c",
                "8192",
                "-b",
                "8192",
                "-ub",
                "8192",
                "--alias",
                memora_context::rerank::MODEL,
            ],
        }
    }
    fn port(self, settings: &memora_model::Settings) -> u16 {
        match self {
            Self::Chat => settings.chat,
            Self::Embed => settings.embedding,
            Self::Rerank => settings.rerank,
        }
    }
    fn online(self, port: u16) -> Option<String> {
        let url = memora_model::loopback_url(port, "/v1/models");
        let response: Value = memora_memory::embedding::client(1)
            .get_json_timeout(&url, Duration::from_millis(350))
            .ok()?;
        response["data"][0]["id"].as_str().map(str::to_owned)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Status,
    Save { role: Role, path: PathBuf },
    Forget { role: Role },
    Start { role: Role },
    Startup { role: Role, enabled: bool },
    Stop { role: Role },
}
#[derive(Default)]
pub struct Models {
    server: Option<PathBuf>,
    preference: Option<PathBuf>,
    owned: HashMap<Role, Child>,
    listen: HashMap<Role, u16>,
    failed: HashMap<Role, String>,
    embedding: Option<std::sync::Arc<workers::Embedding>>,
    cpu: Option<(Child, u16)>,
    embed_life: Arc<AtomicU64>,
    #[cfg(test)]
    test_managed_embed_port: Option<u16>,
}

fn weight(path: &Path, role: Role) -> Result<PathBuf> {
    ensure!(
        path.is_absolute() && path.is_file(),
        "请选择本机的 GGUF 文件"
    );
    let path = path.canonicalize()?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("路径编码无效")?
        .to_lowercase();
    ensure!(name.ends_with(".gguf"), "仅支持 GGUF 模型");
    if name.contains("-of-") {
        ensure!(name.contains("-00001-of-"), "请选择分片模型的第一片")
    }
    match role {
        Role::Embed => ensure!(
            (name.contains("qwen3-embedding-0.6b") && name.contains("q8_0"))
                || gguf::qwen_embedding(&path)?,
            "请选择 Qwen3-Embedding-0.6B Q8_0"
        ),
        Role::Rerank => ensure!(
            name.contains("bge-reranker-v2-m3") && name.contains("q8_0"),
            "请选择 bge-reranker-v2-m3 Q8_0"
        ),
        Role::Chat => ensure!(
            !name.contains("embedding") && !name.contains("reranker"),
            "请选择对话模型"
        ),
    }
    let mut magic = [0; 4];
    File::open(&path)?.read_exact(&mut magic)?;
    ensure!(&magic == b"GGUF", "文件不是 GGUF 模型");
    Ok(path)
}

impl Models {
    pub(crate) fn load(home: &Path, db: &Connection) -> Result<Self> {
        let pref = memora_storage::data_dir(home).join("llama-server-path");
        let mut host = Self::default();
        if let Ok(path) = std::fs::read_to_string(&pref) {
            let _ = host.select_server(Path::new(&path));
        }
        host.preference = Some(pref);
        for role in [Role::Chat, Role::Embed, Role::Rerank] {
            let path: Option<String> = db
                .query_row(
                    "SELECT path FROM local_weight JOIN model_autostart USING(role) WHERE role=?",
                    [role.id()],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(path) = path
                && let Err(e) = host.start(db, role, Path::new(&path))
            {
                host.failed.insert(role, e.to_string());
            }
        }
        Ok(host)
    }
    fn start(&mut self, db: &Connection, role: Role, path: &Path) -> Result<()> {
        let settings = memora_model::Settings::read(db)?;
        let port = role.port(&settings);
        let args = role.args();
        let model = weight(path, role)?;
        ensure!(
            !self.owned.contains_key(&role)
                && TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).is_err(),
            "端口正在使用，请勿重复启动"
        );
        let server = self.executable().context("请先选择 llama-server")?;
        let mut cmd = Command::new(&server);
        cmd.env_clear()
            .args([
                "--offline",
                "--no-ui",
                "--host",
                memora_model::LOOPBACK,
                "--port",
                &port.to_string(),
                "-m",
            ])
            .arg(&model)
            .args(args);
        let embedding = if role == Role::Embed {
            let config = workers::Embedding::new(server, model.clone())?;
            config.configure(&mut cmd);
            #[cfg(target_os = "macos")]
            cmd.args(["-ngl", "99"]);
            Some(std::sync::Arc::new(config))
        } else {
            cmd.args(["-np", "1"]);
            None
        };
        if role == Role::Chat {
            cmd.arg("--alias").arg(model.file_stem().unwrap());
        }
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("无法启动 llama-server，请检查执行权限")?;
        if role == Role::Embed {
            self.embedding = embedding;
            self.bump_embed_life();
        }
        self.owned.insert(role, child);
        self.listen.insert(role, port);
        self.failed.remove(&role);

        Ok(())
    }
    pub(crate) fn embed_life(&self) -> Arc<AtomicU64> {
        self.embed_life.clone()
    }
    pub(crate) fn embed_generation(&self) -> u64 {
        self.embed_life.load(Ordering::Acquire)
    }
    fn bump_embed_life(&self) {
        self.embed_life.fetch_add(1, Ordering::Release);
    }
    #[cfg(test)]
    pub(crate) fn bump_embed_life_for_test(&self) {
        self.bump_embed_life();
    }
    pub fn select_server(&mut self, path: &Path) -> Result<()> {
        ensure!(
            path.is_file()
                && path
                    .file_name()
                    .is_some_and(|n| n == "llama-server" || n == "llama-server.exe"),
            "请选择 llama-server 可执行文件"
        );
        ensure!(path.is_absolute(), "需要绝对路径");
        if let Some(pref) = &self.preference {
            std::fs::create_dir_all(pref.parent().unwrap())?;
            let mut tmp = tempfile::NamedTempFile::new_in(pref.parent().unwrap())?;
            std::io::Write::write_all(&mut tmp, path.to_str().context("程序路径无效")?.as_bytes())?;
            tmp.persist(pref)?;
        }
        self.server = Some(path.canonicalize()?);
        Ok(())
    }
    fn executable(&self) -> Option<PathBuf> {
        self.server
            .clone()
            .or_else(|| {
                env::var_os("MEMORA_LLAMA_SERVER")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute() && p.is_file())
            })
            .or_else(|| {
                let mut dirs: Vec<PathBuf> =
                    env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
                #[cfg(not(windows))]
                dirs.extend([
                    PathBuf::from("/opt/homebrew/bin"),
                    PathBuf::from("/usr/local/bin"),
                ]);
                dirs.into_iter()
                    .filter(|p| p.is_absolute())
                    .map(|p| {
                        p.join(if cfg!(windows) {
                            "llama-server.exe"
                        } else {
                            "llama-server"
                        })
                    })
                    .find(|p| p.is_file())
            })
    }
    fn reap(&mut self) {
        let had_embed = self.owned.contains_key(&Role::Embed);
        self.owned.retain(|role, child| {
            if let Ok(Some(_)) = child.try_wait() {
                self.failed.insert(
                    *role,
                    "服务启动失败或已退出，请检查内存、模型文件和 llama.cpp 版本".into(),
                );
                self.listen.remove(role);
                false
            } else {
                true
            }
        });
        if had_embed && !self.owned.contains_key(&Role::Embed) {
            self.bump_embed_life();
            self.stop_helper();
            self.embedding = None;
        } else if !self.owned.contains_key(&Role::Embed) {
            self.stop_helper();
            self.embedding = None;
        }
    }
    pub fn stop_all(&mut self) {
        if self.owned.contains_key(&Role::Embed) {
            self.bump_embed_life();
        }
        self.stop_helper();
        self.embedding = None;
        self.listen.clear();
        for (_, mut child) in self.owned.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    pub(crate) fn managed_embed_port(&mut self) -> Option<u16> {
        #[cfg(test)]
        if self.test_managed_embed_port.is_some() {
            return self.test_managed_embed_port;
        }
        self.reap();
        self.owned
            .contains_key(&Role::Embed)
            .then_some(self.listen.get(&Role::Embed).copied())
            .flatten()
    }

    #[cfg(test)]
    pub(crate) fn set_managed_embed_port_for_test(&mut self, port: Option<u16>) {
        self.test_managed_embed_port = port;
    }
    pub(crate) fn managed_chat_port(&mut self, db: &Connection) -> Option<u16> {
        self.reap();
        let port = memora_model::Settings::read(db)
            .map(|settings| settings.chat)
            .unwrap_or(memora_model::DEFAULT_CHAT_PORT);
        (self.listen.get(&Role::Chat).copied() == Some(port) && Role::Chat.online(port).is_some())
            .then_some(port)
    }
    pub(crate) fn handle(&mut self, db: &Connection, action: Action) -> Result<Value> {
        self.reap();
        let saved = |role: Role| {
            db.query_row(
                "SELECT path FROM local_weight WHERE role=?",
                [role.id()],
                |r| r.get::<_, String>(0),
            )
            .optional()
        };
        let server = self.executable();
        match action {
            Action::Status => (),
            Action::Save { role, path } => {
                ensure!(!self.owned.contains_key(&role), "请先停止当前服务");
                let path = weight(&path, role)?;
                db.execute(
                    "INSERT OR REPLACE INTO local_weight VALUES(?,?)",
                    params![role.id(), path.to_str().context("无效的路径")?],
                )?;
                self.failed.remove(&role);
            }
            Action::Forget { role } => {
                ensure!(!self.owned.contains_key(&role), "请先停止当前服务");
                db.execute("DELETE FROM local_weight WHERE role=?", [role.id()])?;
                self.failed.remove(&role);
            }
            Action::Start { role } => {
                self.start(db, role, Path::new(&saved(role)?.context("请先选择模型")?))?
            }
            Action::Startup { role, enabled } => {
                if enabled {
                    ensure!(
                        saved(role)?.is_some() && server.is_some(),
                        "请先设置程序与模型"
                    );
                    db.execute(
                        "INSERT OR IGNORE INTO model_autostart VALUES(?)",
                        [role.id()],
                    )?;
                } else {
                    db.execute("DELETE FROM model_autostart WHERE role=?", [role.id()])?;
                }
            }
            Action::Stop { role } => {
                let mut child = self
                    .owned
                    .remove(&role)
                    .context("只能停止 Memora 启动的服务")?;
                self.listen.remove(&role);
                if role == Role::Embed {
                    self.bump_embed_life();
                    self.stop_helper();
                    self.embedding = None;
                }
                child.kill()?;
                child.wait()?;
            }
        }
        let mut items = Vec::new();
        let settings = memora_model::Settings::read(db)?;
        for role in [Role::Chat, Role::Embed, Role::Rerank] {
            let id = role.id();
            let configured = role.port(&settings);
            let owned = self.owned.contains_key(&role);
            let listen = self.listen.get(&role).copied();
            let port = if owned {
                listen.unwrap_or(configured)
            } else {
                configured
            };
            let startup: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM model_autostart WHERE role=?)",
                [id],
                |r| r.get(0),
            )?;
            let error = if owned && listen != Some(configured) {
                Some("保存的端口已更改，请停止后重新启动服务")
            } else {
                self.failed.get(&role).map(String::as_str)
            };
            items.push(json!({"startup":startup,"role":id,"port":port,"path":saved(role)?,"online":role.online(port),"owned":owned,"error":error}));
        }
        Ok(json!({"server":server,"items":items}))
    }
}
impl Drop for Models {
    fn drop(&mut self) {
        self.stop_all()
    }
}

#[test]
fn weights_are_role_checked_and_external_services_cannot_be_stopped() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("sample.gguf");
    std::fs::write(&path, b"HTML")?;
    assert!(weight(&path, Role::Chat).is_err());
    std::fs::write(&path, b"GGUF")?;
    assert!(weight(&path, Role::Chat).is_ok());
    assert!(weight(&path, Role::Embed).is_err());
    assert!(weight(&path, Role::Rerank).is_err());
    let mut m = Models::default();
    let db = memora_memory::MemoryStore::database(Path::new(":memory:"))?;
    assert!(m.handle(&db, Action::Stop { role: Role::Chat }).is_err());
    assert!(m.select_server(&path).is_err());
    let part = temp.path().join("sample-00002-of-00002.gguf");
    std::fs::copy(&path, &part)?;
    assert!(weight(&part, Role::Chat).is_err());
    Ok(())
}

#[cfg(test)]
impl Models {
    pub(crate) fn start_embedding_for_bench(&mut self, db: &Connection, path: &str) -> Result<()> {
        self.start(db, Role::Embed, Path::new(path))
    }
}
