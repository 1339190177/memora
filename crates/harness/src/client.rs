//! Blocking ACP client used by tests and hosts that launch `memora acp`.
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, ConnectionTo,
    schema::{ProtocolVersion, v1::*},
};
use anyhow::{Result, anyhow};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

/// Collected output from one ACP stdio session.
#[derive(Clone, Debug, Default)]
pub struct ClientReport {
    pub agent_name: Option<String>,
    pub session_id: String,
    pub updates: Vec<String>,
    pub thoughts: Vec<String>,
    pub answer: String,
    pub stop_reason: Option<String>,
}

enum Command {
    NewSession {
        cwd: PathBuf,
        reply: oneshot::Sender<Result<String>>,
    },
    Prompt {
        session_id: String,
        text: String,
        cancel_after: Option<Duration>,
        reply: oneshot::Sender<Result<ClientReport>>,
    },
    Shutdown,
}

/// Harness ACP client connected to a stdio agent process.
pub struct StdioClient {
    tx: mpsc::UnboundedSender<Command>,
    worker: Option<thread::JoinHandle<()>>,
    agent_name: Option<String>,
}

impl StdioClient {
    /// Build a shell-style command line for [`Self::spawn`].
    pub fn command_line(program: impl AsRef<Path>, args: &[impl AsRef<str>]) -> String {
        let mut command = shell_quote(&program.as_ref().display().to_string());
        for arg in args {
            command.push(' ');
            command.push_str(&shell_quote(arg.as_ref()));
        }
        command
    }

    /// Launch `command` as an ACP agent and complete `initialize`.
    pub fn spawn(command: impl AsRef<str>) -> Result<Self> {
        let command = command.as_ref().to_string();
        let agent: AcpAgent = command
            .parse()
            .map_err(|_| anyhow!("invalid ACP command: {command}"))?;
        Self::connect(agent)
    }

    /// Launch an ACP agent from an explicit executable and argument list.
    pub fn spawn_config(config: AcpAgentConfig) -> Result<Self> {
        Self::connect(AcpAgent::new(config))
    }

    /// Launch `program` with arguments and optional environment variables.
    pub fn spawn_program(
        program: impl AsRef<Path>,
        args: &[impl AsRef<str>],
        env: &[(&str, &str)],
    ) -> Result<Self> {
        let mut config = AcpAgentConfig::new(program.as_ref());
        for arg in args {
            config = config.arg(arg.as_ref());
        }
        for (key, value) in env {
            config = config.env(*key, *value);
        }
        Self::spawn_config(config)
    }

    fn connect(agent: AcpAgent) -> Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(run_client(agent, rx, ready_tx));
            runtime.shutdown_timeout(Duration::from_secs(2));
        });
        match ready_rx.recv_timeout(Duration::from_secs(16)) {
            Ok(Ok(agent_name)) => Ok(Self {
                tx,
                worker: Some(worker),
                agent_name,
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                drop(tx);
                let _ = worker.join();
                anyhow::bail!("ACP initialize timed out")
            }
        }
    }

    pub fn agent_name(&self) -> Option<&str> {
        self.agent_name.as_deref()
    }

    pub fn new_session(&self, cwd: impl AsRef<Path>) -> Result<String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::NewSession {
                cwd: cwd.as_ref().to_path_buf(),
                reply,
            })
            .map_err(|_| anyhow!("ACP client disconnected"))?;
        rx.blocking_recv()
            .map_err(|_| anyhow!("ACP client disconnected"))?
    }

    pub fn prompt(&self, session_id: &str, text: &str) -> Result<ClientReport> {
        self.prompt_with_cancel(session_id, text, None)
    }

    pub fn prompt_and_cancel(&self, session_id: &str, text: &str) -> Result<ClientReport> {
        self.prompt_with_cancel(session_id, text, Some(Duration::ZERO))
    }

    pub fn prompt_and_cancel_after(
        &self,
        session_id: &str,
        text: &str,
        delay: Duration,
    ) -> Result<ClientReport> {
        self.prompt_with_cancel(session_id, text, Some(delay))
    }

    fn prompt_with_cancel(
        &self,
        session_id: &str,
        text: &str,
        cancel_after: Option<Duration>,
    ) -> Result<ClientReport> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::Prompt {
                session_id: session_id.to_string(),
                text: text.to_string(),
                cancel_after,
                reply,
            })
            .map_err(|_| anyhow!("ACP client disconnected"))?;
        let mut report = rx
            .blocking_recv()
            .map_err(|_| anyhow!("ACP client disconnected"))??;
        report.agent_name = self.agent_name.clone();
        Ok(report)
    }

    pub fn shutdown(mut self) -> Result<()> {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| anyhow!("ACP client thread panicked"))?;
        }
        Ok(())
    }
}

impl Drop for StdioClient {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn run_client(
    agent: AcpAgent,
    mut rx: mpsc::UnboundedReceiver<Command>,
    ready: std::sync::mpsc::Sender<Result<Option<String>>>,
) {
    let updates = Arc::new(Mutex::new(ClientReport::default()));
    let collected = updates.clone();
    let ready_ok = ready.clone();
    let result = Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                let mut state = collected.lock().unwrap();
                match notification.update {
                    SessionUpdate::AgentMessageChunk(chunk) => {
                        if let ContentBlock::Text(text) = chunk.content {
                            state.answer.push_str(&text.text);
                            state.updates.push(text.text);
                        }
                    }
                    SessionUpdate::AgentThoughtChunk(chunk) => {
                        if let ContentBlock::Text(text) = chunk.content {
                            state.thoughts.push(text.text);
                        }
                    }
                    _ => {}
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent, async move |conn: ConnectionTo<Agent>| {
            let initialized = tokio::time::timeout(
                Duration::from_secs(15),
                conn.send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task(),
            )
            .await
            .map_err(|_| agent_client_protocol::Error::internal_error())??;
            let agent_name = initialized
                .agent_info
                .map(|info| format!("{} {}", info.name, info.version));
            let _ = ready_ok.send(Ok(agent_name));
            while let Some(command) = rx.recv().await {
                match command {
                    Command::Shutdown => break,
                    Command::NewSession { cwd, reply } => {
                        let result = conn
                            .send_request(NewSessionRequest::new(cwd))
                            .block_task()
                            .await
                            .map(|session| session.session_id.0.to_string())
                            .map_err(anyhow::Error::from);
                        let _ = reply.send(result);
                    }
                    Command::Prompt {
                        session_id,
                        text,
                        cancel_after,
                        reply,
                    } => {
                        {
                            let mut state = updates.lock().unwrap();
                            state.answer.clear();
                            state.updates.clear();
                            state.thoughts.clear();
                            state.stop_reason = None;
                            state.session_id = session_id.clone();
                        }
                        let request = conn
                            .send_request(PromptRequest::new(
                                session_id.clone(),
                                vec![ContentBlock::Text(TextContent::new(text))],
                            ))
                            .block_task();
                        tokio::pin!(request);
                        let reply_result = if let Some(delay) = cancel_after {
                            let started = Instant::now();
                            loop {
                                tokio::select! {
                                    result = &mut request => {
                                        break result
                                            .map(|response| stop_reason_name(response.stop_reason))
                                            .map_err(anyhow::Error::from);
                                    }
                                    _ = tokio::time::sleep(Duration::from_millis(10)) => {
                                        let saw_update = {
                                            let state = updates.lock().unwrap();
                                            !state.updates.is_empty() || !state.thoughts.is_empty()
                                        };
                                        let waited = started.elapsed();
                                        let ready = if delay.is_zero() {
                                            saw_update || waited > Duration::from_secs(5)
                                        } else {
                                            waited >= delay
                                        };
                                        if ready {
                                            conn.send_notification(CancelNotification::new(
                                                session_id.clone(),
                                            ))?;
                                            break tokio::time::timeout(
                                                Duration::from_secs(8),
                                                request,
                                            )
                                            .await
                                            .map_err(|_| anyhow!("cancel timed out"))?
                                            .map(|response| stop_reason_name(response.stop_reason))
                                            .map_err(anyhow::Error::from);
                                        }
                                    }
                                }
                            }
                        } else {
                            request
                                .await
                                .map(|response| stop_reason_name(response.stop_reason))
                                .map_err(anyhow::Error::from)
                        };
                        let result = reply_result.map(|stop_reason| {
                            let mut state = updates.lock().unwrap();
                            state.stop_reason = Some(stop_reason);
                            state.clone()
                        });
                        let _ = reply.send(result);
                    }
                }
            }
            Ok(())
        })
        .await;
    if let Err(err) = result {
        let _ = ready.send(Err(anyhow!(err)));
    }
}

fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".into();
    }
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "/._-+:".contains(ch))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn stop_reason_name(reason: StopReason) -> String {
    match reason {
        StopReason::EndTurn => "end_turn".into(),
        StopReason::Cancelled => "cancelled".into(),
        StopReason::MaxTokens => "max_tokens".into(),
        StopReason::MaxTurnRequests => "max_turn_requests".into(),
        StopReason::Refusal => "refusal".into(),
        _ => "other".into(),
    }
}
