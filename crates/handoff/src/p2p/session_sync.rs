use super::endpoint::{EndpointOptions, bind_endpoint, close_endpoint, connect};
use super::frame::{MAX_SYNC_BYTES, RPC_TIMEOUT, read_json, write_json};
use super::ids::{self, endpoint_id_hex};
use super::session::{
    SessionCoordinator, SessionEvent, SessionKey, SessionReplica, SessionRequest,
    SessionSyncRequest,
};
use anyhow::{Context as _, Result};
use iroh::Endpoint;
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const SESSION_ALPN: &[u8] = b"memora/session-sync/1";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum SessionReply {
    Event { event: Box<SessionEvent> },
    Events { events: Vec<SessionEvent> },
    Error { message: String },
}

#[derive(Clone)]
struct SessionProtocol {
    coordinator: Arc<SessionCoordinator>,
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
        loop {
            let (mut send, mut recv) = match connection.accept_bi().await {
                Ok(streams) => streams,
                Err(_) => break,
            };
            let request: SessionRequest = read_json(&mut recv, 16_384).await?;
            let reply = match request {
                SessionRequest::Sync(sync) => match self.coordinator.sync(&sync) {
                    Ok(events) => SessionReply::Events { events },
                    Err(error) => SessionReply::Error {
                        message: error.to_string(),
                    },
                },
                other => match self.coordinator.apply(&remote, other) {
                    Ok(event) => SessionReply::Event {
                        event: Box::new(event),
                    },
                    Err(error) => SessionReply::Error {
                        message: error.to_string(),
                    },
                },
            };
            write_json(&mut send, &reply).await?;
            send.finish()
                .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
        }
        Ok(())
    }
}

pub struct SessionHost {
    pub coordinator: Arc<SessionCoordinator>,
    endpoint: Endpoint,
    router: Router,
}

impl SessionHost {
    pub fn addr(&self) -> iroh::EndpointAddr {
        self.endpoint.addr()
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub async fn shutdown(self) -> Result<()> {
        self.router
            .shutdown()
            .await
            .map_err(|error| anyhow::anyhow!("router shutdown: {error}"))?;
        close_endpoint(&self.endpoint).await;
        Ok(())
    }
}

pub async fn serve_session(key: SessionKey) -> Result<SessionHost> {
    let coordinator = Arc::new(SessionCoordinator::new(key.clone()));
    let endpoint = bind_endpoint(EndpointOptions {
        secret_key: key.secret().clone(),
        alpns: vec![SESSION_ALPN.to_vec()],
        offline: true,
    })
    .await?;
    let router = Router::builder(endpoint.clone())
        .accept(
            SESSION_ALPN,
            SessionProtocol {
                coordinator: coordinator.clone(),
            },
        )
        .spawn();
    Ok(SessionHost {
        coordinator,
        endpoint,
        router,
    })
}

pub struct SessionClient {
    key: SessionKey,
    endpoint: Endpoint,
    coordinator_addr: iroh::EndpointAddr,
    coordinator_key: iroh::PublicKey,
    pub replica: SessionReplica,
}

impl SessionClient {
    pub async fn connect(
        key: SessionKey,
        coordinator_addr: iroh::EndpointAddr,
        coordinator_key: iroh::PublicKey,
    ) -> Result<Self> {
        let endpoint = bind_endpoint(EndpointOptions {
            secret_key: key.secret().clone(),
            alpns: vec![],
            offline: true,
        })
        .await?;
        Ok(Self {
            key,
            endpoint,
            coordinator_addr,
            coordinator_key,
            replica: SessionReplica::default(),
        })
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
                self.replica.ingest_one(self.coordinator_key, &event)?;
                Ok(*event)
            }
            SessionReply::Error { message } => anyhow::bail!(message),
            SessionReply::Events { .. } => anyhow::bail!("unexpected sync reply"),
        }
    }

    pub async fn sync(&mut self, session_id: &str, after_seq: u64) -> Result<Vec<SessionEvent>> {
        ids::session_id(session_id)?;
        let reply = self
            .roundtrip(SessionRequest::Sync(SessionSyncRequest {
                session_id: session_id.to_string(),
                after_seq,
            }))
            .await?;
        match reply {
            SessionReply::Events { events } => {
                self.replica.ingest(self.coordinator_key, &events)?;
                Ok(events)
            }
            SessionReply::Error { message } => anyhow::bail!(message),
            SessionReply::Event { .. } => anyhow::bail!("unexpected event reply"),
        }
    }

    async fn roundtrip(&self, request: SessionRequest) -> Result<SessionReply> {
        tokio::time::timeout(RPC_TIMEOUT, async {
            let connection =
                connect(&self.endpoint, self.coordinator_addr.clone(), SESSION_ALPN).await?;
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

    pub async fn shutdown(self) -> Result<()> {
        close_endpoint(&self.endpoint).await;
        Ok(())
    }
}
