use super::endpoint::{
    EndpointDiagnostics, EndpointOptions, bind_endpoint, close_endpoint, connect, diagnostics,
};
use super::frame::{
    MAX_AUTH_FAILURES, MAX_SYNC_BYTES, finish_and_flush, finish_rejection, read_json, rpc_timeout,
    write_json,
};
use super::ids::{self, PassphraseVerifier, endpoint_id_hex};
use super::session::{
    SessionAuth, SessionCoordinator, SessionEvent, SessionKey, SessionReplica, SessionReply,
    SessionRequest, SessionSyncRequest,
};
use super::ticket::MemoraSessionTicket;
use anyhow::{Context as _, Result, ensure};
use iroh::Endpoint;
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SESSION_ALPN: &[u8] = b"memora/session-sync/1";

#[derive(Clone, Debug)]
pub struct SessionServeOptions {
    pub offline: bool,
    pub relay_url: Option<String>,
    pub passphrase: Option<String>,
    pub state_file: Option<PathBuf>,
}

impl Default for SessionServeOptions {
    fn default() -> Self {
        Self {
            offline: true,
            relay_url: None,
            passphrase: None,
            state_file: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionConnectOptions {
    pub offline: bool,
    pub relay_url: Option<String>,
    pub passphrase: String,
}

impl Default for SessionConnectOptions {
    fn default() -> Self {
        Self {
            offline: true,
            relay_url: None,
            passphrase: String::new(),
        }
    }
}

struct AuthGate {
    verifier: PassphraseVerifier,
    failures: Mutex<HashMap<String, u32>>,
}

impl AuthGate {
    fn new(verifier: PassphraseVerifier) -> Self {
        Self {
            verifier,
            failures: Mutex::new(HashMap::new()),
        }
    }

    fn authenticate(&self, remote: &str, presented: &str) -> Result<()> {
        let mut failures = self.failures.lock().expect("auth");
        let count = failures.get(remote).copied().unwrap_or(0);
        ensure!(
            count < MAX_AUTH_FAILURES,
            "session passphrase locked after repeated failures"
        );
        if !self.verifier.verify(presented) {
            let next = count.saturating_add(1);
            failures.insert(remote.to_string(), next);
            if next >= MAX_AUTH_FAILURES {
                anyhow::bail!("session passphrase locked after repeated failures");
            }
            anyhow::bail!("session passphrase rejected");
        }
        failures.remove(remote);
        Ok(())
    }
}

#[derive(Clone)]
struct SessionProtocol {
    coordinator: Arc<SessionCoordinator>,
    auth: Arc<AuthGate>,
    persist_path: Option<PathBuf>,
    persist_lock: Arc<Mutex<()>>,
}

impl std::fmt::Debug for SessionProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionProtocol").finish()
    }
}

impl ProtocolHandler for SessionProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let _ = self.handle(connection).await;
        Ok(())
    }
}

impl SessionProtocol {
    async fn handle(&self, connection: Connection) -> Result<()> {
        let remote = endpoint_id_hex(connection.remote_id());
        if !self.handshake(&connection, &remote).await? {
            return Ok(());
        }
        loop {
            let (mut send, mut recv) =
                match tokio::time::timeout(rpc_timeout(false), connection.accept_bi()).await {
                    Ok(Ok(streams)) => streams,
                    _ => break,
                };
            let request: SessionRequest =
                tokio::time::timeout(rpc_timeout(false), read_json(&mut recv, 16_384))
                    .await
                    .context("session request timed out")??;
            let reply = match request {
                SessionRequest::Sync(sync) => match self.coordinator.sync(&sync) {
                    Ok(events) => SessionReply::Events { events },
                    Err(error) => SessionReply::Error {
                        message: error.to_string(),
                    },
                },
                other => match self.coordinator.apply(&remote, other) {
                    Ok(event) => {
                        if let Err(error) = self.persist() {
                            SessionReply::Error {
                                message: error.to_string(),
                            }
                        } else {
                            SessionReply::Event {
                                event: Box::new(event),
                            }
                        }
                    }
                    Err(error) => SessionReply::Error {
                        message: error.to_string(),
                    },
                },
            };
            tokio::time::timeout(rpc_timeout(false), write_json(&mut send, &reply))
                .await
                .context("session reply timed out")??;
            finish_and_flush(&mut send, rpc_timeout(false)).await?;
        }
        Ok(())
    }

    async fn handshake(&self, connection: &Connection, remote: &str) -> Result<bool> {
        let (mut send, mut recv) = tokio::time::timeout(rpc_timeout(false), connection.accept_bi())
            .await
            .context("session auth stream timed out")?
            .map_err(|error| anyhow::anyhow!("accept auth stream: {error}"))?;
        let auth: SessionAuth =
            tokio::time::timeout(rpc_timeout(false), read_json(&mut recv, 4_096))
                .await
                .context("session auth timed out")??;
        let reply = match self.auth.authenticate(remote, &auth.passphrase) {
            Ok(()) => SessionReply::Ready,
            Err(error) => SessionReply::Error {
                message: error.to_string(),
            },
        };
        let ok = matches!(reply, SessionReply::Ready);
        tokio::time::timeout(rpc_timeout(false), write_json(&mut send, &reply))
            .await
            .context("session auth reply timed out")??;
        if ok {
            finish_and_flush(&mut send, rpc_timeout(false)).await?;
        } else {
            finish_rejection(connection, &mut send, rpc_timeout(false)).await?;
        }
        Ok(ok)
    }

    fn persist(&self) -> Result<()> {
        let Some(path) = self.persist_path.as_deref() else {
            return Ok(());
        };
        let _guard = self.persist_lock.lock().expect("persist");
        self.coordinator.persist_to(path, &self.auth.verifier)
    }
}

pub struct SessionHost {
    pub coordinator: Arc<SessionCoordinator>,
    /// Present only when this process created or was given the passphrase.
    pub passphrase: Option<String>,
    pub loaded_existing_verifier: bool,
    verifier: PassphraseVerifier,
    endpoint: Endpoint,
    router: Router,
    persist_path: Option<PathBuf>,
    persist_lock: Arc<Mutex<()>>,
}

impl SessionHost {
    pub fn addr(&self) -> iroh::EndpointAddr {
        self.endpoint.addr()
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn ticket(&self) -> Result<MemoraSessionTicket> {
        Ok(MemoraSessionTicket {
            endpoint_addr: self.addr(),
            coordinator_id: self.coordinator.coordinator_id(),
        })
    }

    pub fn diagnostics(&self, offline: bool) -> EndpointDiagnostics {
        diagnostics(&self.endpoint, offline)
    }

    pub fn persist(&self) -> Result<()> {
        let Some(path) = self.persist_path.as_deref() else {
            return Ok(());
        };
        let _guard = self.persist_lock.lock().expect("persist");
        self.coordinator.persist_to(path, &self.verifier)
    }

    pub async fn shutdown(self) -> Result<()> {
        self.router
            .shutdown()
            .await
            .map_err(|error| anyhow::anyhow!("router shutdown: {error}"))?;
        self.persist()?;
        close_endpoint(&self.endpoint).await;
        Ok(())
    }
}

pub async fn serve_session(key: SessionKey) -> Result<SessionHost> {
    serve_session_with_offline(key, true).await
}

pub async fn serve_session_with_offline(key: SessionKey, offline: bool) -> Result<SessionHost> {
    serve_session_with_options(
        key,
        SessionServeOptions {
            offline,
            passphrase: Some(test_passphrase()),
            ..SessionServeOptions::default()
        },
    )
    .await
}

pub async fn serve_session_with_options(
    key: SessionKey,
    options: SessionServeOptions,
) -> Result<SessionHost> {
    let bind_key = key.secret().clone();
    let (coordinator, verifier, passphrase, loaded_existing_verifier) =
        load_or_create_coordinator(key, &options)?;
    if let Some(value) = passphrase.as_deref() {
        validate_passphrase(value)?;
    }
    ensure!(
        coordinator.coordinator_id() == ids::endpoint_id_hex(bind_key.public()),
        "session identity does not match the coordinator key"
    );
    let coordinator = Arc::new(coordinator);
    let endpoint = bind_endpoint(EndpointOptions {
        secret_key: bind_key,
        alpns: vec![SESSION_ALPN.to_vec()],
        offline: options.offline,
        relay_url: options.relay_url.clone(),
    })
    .await?;
    let persist_path = options.state_file.clone();
    let persist_lock = Arc::new(Mutex::new(()));
    if let Some(path) = persist_path.as_deref() {
        coordinator.persist_to(path, &verifier)?;
    }
    let router = Router::builder(endpoint.clone())
        .accept(
            SESSION_ALPN,
            SessionProtocol {
                coordinator: coordinator.clone(),
                auth: Arc::new(AuthGate::new(verifier.clone())),
                persist_path: persist_path.clone(),
                persist_lock: persist_lock.clone(),
            },
        )
        .spawn();
    Ok(SessionHost {
        coordinator,
        passphrase,
        loaded_existing_verifier,
        verifier,
        endpoint,
        router,
        persist_path,
        persist_lock,
    })
}

fn load_or_create_coordinator(
    key: SessionKey,
    options: &SessionServeOptions,
) -> Result<(SessionCoordinator, PassphraseVerifier, Option<String>, bool)> {
    if let Some(path) = options.state_file.as_deref()
        && path.exists()
    {
        let (coordinator, verifier) = SessionCoordinator::load_from(path, key)?;
        if let Some(expected) = options.passphrase.as_deref() {
            validate_passphrase(expected)?;
            ensure!(
                verifier.verify(expected),
                "provided passphrase does not match persisted session state"
            );
            return Ok((coordinator, verifier, Some(expected.to_string()), true));
        }
        return Ok((coordinator, verifier, None, true));
    }
    let passphrase = match options.passphrase.as_deref() {
        Some(value) => value.to_string(),
        None => ids::random_secret()?,
    };
    let verifier = PassphraseVerifier::generate(&passphrase)?;
    Ok((
        SessionCoordinator::new(key),
        verifier,
        Some(passphrase),
        false,
    ))
}

pub fn test_passphrase() -> String {
    "memora-p2p-offline-test-passphrase".into()
}

pub fn validate_passphrase(value: &str) -> Result<()> {
    ensure!(
        (16..=128).contains(&value.len()),
        "passphrase must be between 16 and 128 characters"
    );
    ensure!(!value.contains('\0'), "passphrase contains NUL");
    Ok(())
}

pub struct SessionClient {
    key: SessionKey,
    endpoint: Endpoint,
    coordinator_addr: iroh::EndpointAddr,
    coordinator_key: iroh::PublicKey,
    passphrase: String,
    offline: bool,
    pub replica: SessionReplica,
}

impl SessionClient {
    pub async fn connect(
        key: SessionKey,
        coordinator_addr: iroh::EndpointAddr,
        coordinator_key: iroh::PublicKey,
    ) -> Result<Self> {
        Self::connect_with_options(
            key,
            coordinator_addr,
            coordinator_key,
            SessionConnectOptions {
                offline: true,
                relay_url: None,
                passphrase: test_passphrase(),
            },
        )
        .await
    }

    pub async fn connect_with_offline(
        key: SessionKey,
        coordinator_addr: iroh::EndpointAddr,
        coordinator_key: iroh::PublicKey,
        offline: bool,
    ) -> Result<Self> {
        Self::connect_with_options(
            key,
            coordinator_addr,
            coordinator_key,
            SessionConnectOptions {
                offline,
                relay_url: None,
                passphrase: test_passphrase(),
            },
        )
        .await
    }

    pub async fn connect_with_options(
        key: SessionKey,
        coordinator_addr: iroh::EndpointAddr,
        coordinator_key: iroh::PublicKey,
        options: SessionConnectOptions,
    ) -> Result<Self> {
        validate_passphrase(&options.passphrase)?;
        let endpoint = bind_endpoint(EndpointOptions {
            secret_key: key.secret().clone(),
            alpns: vec![],
            offline: options.offline,
            relay_url: options.relay_url.clone(),
        })
        .await?;
        let client = Self {
            key,
            endpoint,
            coordinator_addr,
            coordinator_key,
            passphrase: options.passphrase,
            offline: options.offline,
            replica: SessionReplica::default(),
        };
        client.authenticate().await?;
        Ok(client)
    }

    pub fn identity(
        &self,
        agent_label: &str,
        session_ref_id: &str,
    ) -> Result<super::session::PeerIdentity> {
        super::session::PeerIdentity::new(self.key.endpoint_id(), agent_label, session_ref_id)
    }

    pub async fn request(&mut self, request: SessionRequest) -> Result<SessionEvent> {
        ids::session_id(request.session_id())?;
        let reply = self.roundtrip(request).await?;
        match reply {
            SessionReply::Event { event } => {
                let expected = self
                    .replica
                    .events
                    .last()
                    .map(|item| item.seq + 1)
                    .unwrap_or(1);
                if event.seq > expected {
                    let after = self.replica.events.last().map(|item| item.seq).unwrap_or(0);
                    self.sync(&event.session_id, after).await?;
                }
                if !self.replica.events.iter().any(|item| item.seq == event.seq) {
                    self.replica.ingest_one(self.coordinator_key, &event)?;
                }
                Ok(*event)
            }
            SessionReply::Error { message } => anyhow::bail!(message),
            SessionReply::Events { .. } | SessionReply::Ready => {
                anyhow::bail!("unexpected sync reply")
            }
        }
    }

    pub async fn sync(&mut self, session_id: &str, after_seq: u64) -> Result<Vec<SessionEvent>> {
        ids::session_id(session_id)?;
        let mut all = Vec::new();
        let mut cursor = after_seq;
        loop {
            let reply = self
                .roundtrip(SessionRequest::Sync(SessionSyncRequest {
                    session_id: session_id.to_string(),
                    after_seq: cursor,
                }))
                .await?;
            match reply {
                SessionReply::Events { events } => {
                    if events.is_empty() {
                        break;
                    }
                    cursor = events.last().map(|event| event.seq).unwrap_or(cursor);
                    self.replica.ingest(self.coordinator_key, &events)?;
                    all.extend(events);
                }
                SessionReply::Error { message } => anyhow::bail!(message),
                SessionReply::Event { .. } | SessionReply::Ready => {
                    anyhow::bail!("unexpected event reply")
                }
            }
        }
        Ok(all)
    }

    async fn authenticate(&self) -> Result<()> {
        tokio::time::timeout(rpc_timeout(self.offline), async {
            let connection = connect(
                &self.endpoint,
                self.coordinator_addr.clone(),
                SESSION_ALPN,
                self.offline,
            )
            .await?;
            self.authenticate_on(&connection).await
        })
        .await
        .context("session auth timed out")?
    }

    async fn roundtrip(&self, request: SessionRequest) -> Result<SessionReply> {
        tokio::time::timeout(rpc_timeout(self.offline), async {
            let connection = connect(
                &self.endpoint,
                self.coordinator_addr.clone(),
                SESSION_ALPN,
                self.offline,
            )
            .await?;
            self.authenticate_on(&connection).await?;
            let (mut send, mut recv) = connection
                .open_bi()
                .await
                .map_err(|error| anyhow::anyhow!("open stream: {error}"))?;
            write_json(&mut send, &request).await?;
            send.finish()
                .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
            read_json(&mut recv, MAX_SYNC_BYTES).await
        })
        .await
        .context("session rpc timed out")?
    }

    async fn authenticate_on(&self, connection: &iroh::endpoint::Connection) -> Result<()> {
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|error| anyhow::anyhow!("open auth stream: {error}"))?;
        write_json(
            &mut send,
            &SessionAuth {
                passphrase: self.passphrase.clone(),
            },
        )
        .await?;
        send.finish()
            .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
        match read_json::<SessionReply>(&mut recv, 4_096).await? {
            SessionReply::Ready => Ok(()),
            SessionReply::Error { message } => anyhow::bail!(message),
            _ => anyhow::bail!("unexpected session auth reply"),
        }
    }

    pub async fn shutdown(self) -> Result<()> {
        close_endpoint(&self.endpoint).await;
        Ok(())
    }
}

pub fn resolve_state_file(state_file: Option<&Path>, state_dir: Option<&Path>) -> Result<PathBuf> {
    match (state_file, state_dir) {
        (Some(_), Some(_)) => anyhow::bail!("pass only one of --state-file or --state-dir"),
        (Some(path), None) => Ok(path.to_path_buf()),
        (None, Some(dir)) => Ok(dir.join("session-state.json")),
        (None, None) => super::fsutil::default_session_state_path(),
    }
}
