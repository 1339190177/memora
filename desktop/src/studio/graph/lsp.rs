//! One local stdio server and an immutable source tree per graph.
//! A failed or timed-out exchange drops the transport before the next request.
use anyhow::{Context, Result, bail, ensure};
use async_process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use futures_lite::{
    future,
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
};
use lsp_types::{SemanticTokens, SemanticTokensLegend};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

#[derive(Default)]
pub(super) struct Session {
    client: Option<Client>,
    snapshot: Option<tempfile::TempDir>,
}

pub(super) struct Tokens {
    pub name: &'static str,
    pub legend: SemanticTokensLegend,
    pub tokens: SemanticTokens,
}

fn server(path: &str) -> Option<(&'static str, &'static str, &'static [&'static str])> {
    Some(match Path::new(path).extension()?.to_str()? {
        "rs" => ("rust-analyzer", "rust", &[]),
        "c" => (
            "clangd",
            "c",
            &["--background-index=false", "--enable-config=false"],
        ),
        "h" | "cc" | "cpp" | "cxx" | "hpp" => (
            "clangd",
            "cpp",
            &["--background-index=false", "--enable-config=false"],
        ),
        "ts" | "mts" | "cts" => ("typescript-language-server", "typescript", &["--stdio"]),
        "tsx" => (
            "typescript-language-server",
            "typescriptreact",
            &["--stdio"],
        ),
        "js" | "mjs" | "cjs" => ("typescript-language-server", "javascript", &["--stdio"]),
        "jsx" => (
            "typescript-language-server",
            "javascriptreact",
            &["--stdio"],
        ),
        "go" => ("gopls", "go", &[]),
        "py" => ("basedpyright-langserver", "python", &["--stdio"]),
        _ => return None,
    })
}

fn snapshot(root: &str, rev: &str) -> Result<tempfile::TempDir> {
    let repo = memora_code::GitRepo::open(root)?;
    let dir = tempfile::tempdir()?;
    let mut bytes = 0;
    for paths in repo.analysis_files(rev)?.chunks(128) {
        for (name, text) in repo.blobs(rev, paths)? {
            bytes += text.len();
            ensure!(bytes <= 256 * 1024 * 1024, "快照过大");
            let file = dir.path().join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::File::create_new(file)
                .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))?;
        }
    }
    Ok(dir)
}

impl Session {
    pub async fn query(&mut self, root: &str, rev: &str, path: &str) -> Result<Tokens> {
        let (name, lang, args) = server(path).context("未配置语言服务器")?;
        let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .collect();
        if let Some(home) = env::var_os("HOME") {
            let home = PathBuf::from(home);
            paths.extend([
                home.join(".cargo/bin"),
                home.join(".local/share/memora/lsp/node_modules/.bin"),
            ]);
        }
        paths.extend([
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            "/usr/bin".into(),
        ]);
        let exe = paths
            .iter()
            .map(|p| p.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
            .find(|p| p.is_file())
            .with_context(|| format!("未找到 {name}"))?;
        if self.snapshot.is_none() {
            self.snapshot = Some(snapshot(root, rev)?);
        }
        let dir = self.snapshot.as_ref().unwrap().path().canonicalize()?;
        let file = dir.join(path).canonicalize()?;
        ensure!(file.starts_with(&dir), "无效路径");
        let text = fs::read_to_string(&file)?;
        let mut workspace = dir.clone();
        if lang == "rust" {
            for ancestor in file.ancestors().skip(1).take_while(|p| p.starts_with(&dir)) {
                if fs::read_to_string(ancestor.join("Cargo.toml"))
                    .is_ok_and(|s| s.lines().any(|l| l.trim() == "[workspace]"))
                {
                    workspace = ancestor.to_owned();
                    break;
                }
            }
        }
        let uri = Url::from_file_path(file)
            .ok()
            .context("无效路径")?
            .to_string();
        future::or(
            async {
                let mut client = match self.client.take() {
                    Some(c) if c.name == name && c.workspace == workspace => c,
                    _ => Client::start(name, exe, args, workspace, env::join_paths(paths)?).await?,
                };
                let result = client.highlight(uri, lang, text).await?;
                self.client = Some(client);
                Ok(result)
            },
            async {
                async_io::Timer::after(Duration::from_secs(30)).await;
                bail!("{name} 超时")
            },
        )
        .await
    }
}

struct Client {
    name: &'static str,
    workspace: PathBuf,
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    seq: u64,
    options: Value,
    provider: Value,
    ready: bool,
    current: Option<String>,
}

impl Client {
    async fn start(
        name: &'static str,
        exe: PathBuf,
        args: &[&str],
        workspace: PathBuf,
        path: std::ffi::OsString,
    ) -> Result<Self> {
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(&workspace)
            .env("PATH", path)
            .env("CARGO_NET_OFFLINE", "true")
            .env("GOPROXY", "off")
            .env("GOTOOLCHAIN", "local")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let options = if name == "rust-analyzer" {
            json!({"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false},"checkOnSave":false,"numThreads":2,"cachePriming":{"enable":false}})
        } else {
            json!({})
        };
        let uri = Url::from_directory_path(&workspace)
            .ok()
            .context("无效目录")?
            .to_string();
        let mut c = Self {
            name,
            workspace,
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            _child: child,
            seq: 0,
            options,
            provider: Value::Null,
            ready: name != "rust-analyzer",
            current: None,
        };
        let init=c.call("initialize",json!({
        "processId":std::process::id(),"rootUri":uri,"workspaceFolders":[{"uri":uri,"name":"Memora"}],
        "initializationOptions":c.options,
        "capabilities":{"general":{"positionEncodings":["utf-16"]},"experimental":{"serverStatusNotification":true},

        "textDocument":{"semanticTokens":{"requests":{"range":true,"full":true},
        "tokenTypes":["namespace","type","class","enum","interface","struct","typeParameter","parameter","variable","property","enumMember","event","function","method","macro","keyword","modifier","comment","string","number","regexp","operator","decorator","builtinType","selfKeyword","lifetime","label","unresolvedReference"],
        "tokenModifiers":["declaration","definition","readonly","static","deprecated","abstract","async","modification","documentation","defaultLibrary","mutable","unsafe","reference","local","public"],
        "formats":["relative"],"multilineTokenSupport":false,"overlappingTokenSupport":false,"augmentsSyntaxTokens":true}}}
    })).await?;
        let caps = &init["capabilities"];
        ensure!(
            caps["positionEncoding"].as_str().unwrap_or("utf-16") == "utf-16",
            "不支持的位置编码"
        );
        c.provider = caps["semanticTokensProvider"].clone();
        c.notify("initialized", json!({})).await?;
        ensure!(c.provider.is_object(), "{name} 不支持语义高亮");
        Ok(c)
    }

    async fn highlight(&mut self, uri: String, lang: &str, text: String) -> Result<Tokens> {
        let legend = serde_json::from_value(self.provider["legend"].clone())?;
        if self.current.as_ref() != Some(&uri) {
            if let Some(old) = self.current.take() {
                self.notify("textDocument/didClose", json!({"textDocument":{"uri":old}}))
                    .await?;
            }
            self.notify(
                "textDocument/didOpen",
                json!({"textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}}),
            )
            .await?;
        }
        while !self.ready {
            self.receive().await?;
        }
        let mut params = json!({"textDocument":{"uri":uri}});
        let method = if self.provider["full"] == true || self.provider["full"].is_object() {
            "textDocument/semanticTokens/full"
        } else {
            ensure!(
                self.provider["range"] == true || self.provider["range"].is_object(),
                "不支持语义高亮"
            );
            params["range"] = json!({"start":{"line":0,"character":0},"end":{"line":text.matches('\n').count(),"character":text.rsplit('\n').next().unwrap().trim_end_matches('\r').encode_utf16().count()}});
            "textDocument/semanticTokens/range"
        };
        let value = self.call(method, params).await?;
        ensure!(!value.is_null(), "暂无语义信息");
        let tokens: SemanticTokens = serde_json::from_value(value)?;
        self.current = Some(uri);
        Ok(Tokens {
            name: self.name,
            legend,
            tokens,
        })
    }

    async fn write(&mut self, msg: Value) -> Result<()> {
        let data = serde_json::to_vec(&msg)?;
        self.input
            .write_all(format!("Content-Length: {}\r\n\r\n", data.len()).as_bytes())
            .await?;
        self.input.write_all(&data).await?;
        self.input.flush().await?;
        Ok(())
    }
    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await
    }
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        for attempt in 0..3 {
            self.seq += 1;
            self.write(json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params}))
                .await?;
            loop {
                let m = self.receive().await?;
                if m.get("method").is_some() || m["id"] != self.seq {
                    continue;
                }
                if let Some(error) = m.get("error") {
                    if attempt < 2 && matches!(error["code"].as_i64(), Some(-32801 | -32802)) {
                        break;
                    }
                    bail!("{} 请求失败 ({})", self.name, error["code"]);
                }
                return Ok(m["result"].clone());
            }
        }
        bail!("语义分析已取消")
    }
    async fn receive(&mut self) -> Result<Value> {
        let mut len = None;
        let mut header = String::new();
        loop {
            let start = header.len();
            ensure!(
                (&mut self.output).take(8192).read_line(&mut header).await? > 0
                    && header.len() <= 8192,
                "{} 连接中断",
                self.name
            );
            let line = header[start..].trim();
            if line.is_empty() {
                break;
            }
            if let Some((key, n)) = line.split_once(':')
                && key.eq_ignore_ascii_case("Content-Length")
            {
                len = Some(n.trim().parse::<usize>()?)
            }
        }
        let n = len.context("LSP 消息缺少长度")?;
        ensure!(n <= 32 * 1024 * 1024, "LSP 消息过大");
        let mut data = vec![0; n];
        self.output.read_exact(&mut data).await?;
        let m: Value = serde_json::from_slice(&data)?;
        if let Some(method) = m["method"].as_str() {
            if method == "experimental/serverStatus" {
                self.ready = m["params"]["quiescent"] == true;
            }
            if let Some(id) = m.get("id") {
                let mut reply = json!({"jsonrpc":"2.0","id":id,"result":null});
                match method {
                    "workspace/configuration" => {
                        reply["result"] = Value::Array(
                            m["params"]["items"]
                                .as_array()
                                .context("配置格式错误")?
                                .iter()
                                .map(|item| {
                                    if item["section"] == self.name {
                                        self.options.clone()
                                    } else {
                                        Value::Null
                                    }
                                })
                                .collect(),
                        )
                    }
                    "workspace/semanticTokens/refresh" => {}
                    "window/workDoneProgress/create" => {}
                    _ => {
                        reply = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported method"}})
                    }
                }
                self.write(reply).await?;
            }
        }
        Ok(m)
    }
}
