use super::endpoint::{
    EndpointOptions, bind_endpoint, close_endpoint, connect, wait_for_direct_addr,
};
use super::frame::{MAX_ENVELOPE_BYTES, RPC_TIMEOUT, read_json, write_json};
use super::ids::{self, endpoint_id_hex};
use super::resume::verify_p2p_envelope_bytes;
use super::ticket::MemoraHandoffTicket;
use crate::model::{HandoffEnvelope, HandoffStatus};
use crate::store::HandoffStore;
use crate::verify_envelope;
use anyhow::{Context as _, Result, ensure};
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, SecretKey};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

pub const HANDOFF_ALPN: &[u8] = b"memora/handoff-rpc/1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffAckAction {
    Accept,
    Consume,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HandoffAck {
    pub action: HandoffAckAction,
    pub idempotency_key: String,
    pub portable_id: String,
    pub envelope_digest: String,
    pub actor: String,
    pub session: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Handshake {
    portable_id: String,
    one_time_secret: String,
    idempotency_key: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RpcReply {
    Envelope { bytes_b64: String },
    Ack { lifecycle: HandoffStatus },
    Error { message: String },
}

#[derive(Clone, Debug)]
pub struct FetchResult {
    pub envelope: HandoffEnvelope,
    pub acks: Vec<HandoffAck>,
    pub lifecycle: HandoffStatus,
}

#[derive(Clone, Debug, Default)]
pub struct ServeOptions {
    pub ttl_secs: i64,
    pub tamper_envelope: bool,
    pub now: Option<i64>,
}

struct ConsumedHandshake {
    endpoint_id: String,
    idempotency_key: String,
}

struct OfferState {
    envelope: HandoffEnvelope,
    envelope_bytes: Vec<u8>,
    ticket: MemoraHandoffTicket,
    consumed: Option<ConsumedHandshake>,
    lifecycle: HandoffStatus,
}

#[derive(Clone)]
struct HandoffProtocol {
    state: Arc<Mutex<OfferState>>,
}

impl std::fmt::Debug for HandoffProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandoffProtocol").finish()
    }
}

impl ProtocolHandler for HandoffProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let _ = self.handle(connection).await;
        Ok(())
    }
}

impl HandoffProtocol {
    async fn handle(&self, connection: Connection) -> Result<()> {
        let remote = endpoint_id_hex(connection.remote_id());
        let (mut send, mut recv) = connection
            .accept_bi()
            .await
            .map_err(|error| anyhow::anyhow!("accept stream: {error}"))?;
        let handshake: Handshake = read_json(&mut recv, 4_096).await?;
        let handshake_result = {
            let mut state = self.state.lock().expect("offer");
            authenticate(&mut state, &handshake, &remote, ids::unix_now())
                .map(|()| state.envelope_bytes.clone())
        };
        let envelope_bytes = match handshake_result {
            Ok(bytes) => bytes,
            Err(error) => {
                write_json(
                    &mut send,
                    &RpcReply::Error {
                        message: error.to_string(),
                    },
                )
                .await?;
                send.finish()
                    .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
                return Ok(());
            }
        };
        write_json(
            &mut send,
            &RpcReply::Envelope {
                bytes_b64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    envelope_bytes,
                ),
            },
        )
        .await?;
        loop {
            let ack: HandoffAck = match read_json(&mut recv, 8_192).await {
                Ok(ack) => ack,
                Err(_) => break,
            };
            let reply = {
                let mut state = self.state.lock().expect("offer");
                match apply_ack(&mut state, &ack, &remote) {
                    Ok(lifecycle) => RpcReply::Ack { lifecycle },
                    Err(error) => RpcReply::Error {
                        message: error.to_string(),
                    },
                }
            };
            write_json(&mut send, &reply).await?;
        }
        send.finish()
            .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
        Ok(())
    }
}

fn authenticate(
    state: &mut OfferState,
    handshake: &Handshake,
    remote: &str,
    issuer_now: i64,
) -> Result<()> {
    ids::portable_id(&handshake.portable_id)?;
    ensure!(
        handshake.portable_id == state.ticket.portable_id,
        "portable_id mismatch"
    );
    ensure!(
        !state.ticket.is_expired_at(issuer_now),
        "handoff ticket expired"
    );
    ensure!(
        state.ticket.secret_matches(&handshake.one_time_secret),
        "one-time secret rejected"
    );
    if let Some(consumed) = &state.consumed {
        ensure!(
            consumed.endpoint_id == remote && consumed.idempotency_key == handshake.idempotency_key,
            "one-time secret already consumed"
        );
        return Ok(());
    }
    state.consumed = Some(ConsumedHandshake {
        endpoint_id: remote.to_string(),
        idempotency_key: handshake.idempotency_key.clone(),
    });
    Ok(())
}

fn apply_ack(state: &mut OfferState, ack: &HandoffAck, remote: &str) -> Result<HandoffStatus> {
    let consumed = state
        .consumed
        .as_ref()
        .context("handshake has not completed")?;
    ensure!(consumed.endpoint_id == remote, "ack endpoint mismatch");
    ensure!(
        ack.portable_id == state.envelope.payload.portable_id,
        "ack portable_id mismatch"
    );
    ensure!(
        ack.envelope_digest == state.envelope.digest,
        "ack digest mismatch"
    );
    ensure!(
        ack.idempotency_key == consumed.idempotency_key,
        "ack idempotency_key mismatch"
    );
    ids::portable_id(&ack.portable_id)?;
    crate::validate::text(&ack.actor, "actor", 256, true)?;
    crate::validate::text(&ack.session, "session", 512, true)?;
    match ack.action {
        HandoffAckAction::Accept => {
            enforce_target(&state.envelope, &ack.actor, &ack.capabilities)?;
            match state.lifecycle {
                HandoffStatus::Open => state.lifecycle = HandoffStatus::Accepted,
                HandoffStatus::Accepted => {}
                other => anyhow::bail!("cannot accept handoff in {other:?}"),
            }
        }
        HandoffAckAction::Consume => match state.lifecycle {
            HandoffStatus::Accepted => state.lifecycle = HandoffStatus::Consumed,
            HandoffStatus::Consumed => {}
            other => anyhow::bail!("cannot consume handoff in {other:?}"),
        },
    }
    Ok(state.lifecycle)
}

fn enforce_target(envelope: &HandoffEnvelope, actor: &str, capabilities: &[String]) -> Result<()> {
    let target = &envelope.payload.target;
    if !target.allowed_agent_ids.is_empty() {
        ensure!(
            target
                .allowed_agent_ids
                .iter()
                .any(|allowed| allowed == actor.trim()),
            "actor is not allowed to accept this handoff"
        );
    }
    for required in &target.required_capabilities {
        ensure!(
            capabilities.iter().any(|capability| capability == required),
            "missing required capability: {required}"
        );
    }
    Ok(())
}

pub struct ServeHandle {
    pub ticket: MemoraHandoffTicket,
    endpoint: Endpoint,
    router: Router,
    state: Arc<Mutex<OfferState>>,
}

impl ServeHandle {
    pub fn lifecycle(&self) -> HandoffStatus {
        self.state.lock().expect("offer").lifecycle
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

pub async fn serve_handoff(
    envelope: HandoffEnvelope,
    secret_key: SecretKey,
    options: ServeOptions,
) -> Result<ServeHandle> {
    verify_envelope(&envelope)?;
    ids::portable_id(&envelope.payload.portable_id)?;
    let mut served = envelope.clone();
    if options.tamper_envelope {
        served.payload.summary.push_str(" tampered");
    }
    let envelope_bytes = serde_json::to_vec(&served)?;
    ensure!(
        envelope_bytes.len() <= MAX_ENVELOPE_BYTES,
        "envelope exceeds byte limit"
    );
    let endpoint = bind_endpoint(EndpointOptions {
        secret_key,
        alpns: vec![HANDOFF_ALPN.to_vec()],
        offline: true,
    })
    .await?;
    let addr = wait_for_direct_addr(&endpoint).await?;
    let now = options.now.unwrap_or_else(ids::unix_now);
    let ttl = if options.ttl_secs > 0 {
        options.ttl_secs
    } else {
        600
    };
    let ticket = MemoraHandoffTicket {
        endpoint_addr: addr,
        portable_id: envelope.payload.portable_id.clone(),
        envelope_digest: envelope.digest.clone(),
        one_time_secret: ids::random_secret()?,
        expires_at: now + ttl,
    };
    let state = Arc::new(Mutex::new(OfferState {
        envelope,
        envelope_bytes,
        ticket: ticket.clone(),
        consumed: None,
        lifecycle: HandoffStatus::Open,
    }));
    let router = Router::builder(endpoint.clone())
        .accept(
            HANDOFF_ALPN,
            HandoffProtocol {
                state: state.clone(),
            },
        )
        .spawn();
    Ok(ServeHandle {
        ticket,
        endpoint,
        router,
        state,
    })
}

pub async fn fetch_handoff(
    ticket: &MemoraHandoffTicket,
    secret_key: SecretKey,
    actor: &str,
    session: &str,
    capabilities: &[String],
) -> Result<FetchResult> {
    ticket.validate_shape()?;
    crate::validate::text(actor, "actor", 256, true)?;
    crate::validate::text(session, "session", 512, true)?;
    let endpoint = bind_endpoint(EndpointOptions {
        secret_key,
        alpns: vec![],
        offline: true,
    })
    .await?;
    let result = tokio::time::timeout(
        RPC_TIMEOUT,
        fetch_on_endpoint(&endpoint, ticket, actor, session, capabilities),
    )
    .await
    .context("fetch timed out")??;
    close_endpoint(&endpoint).await;
    Ok(result)
}

async fn fetch_on_endpoint(
    endpoint: &Endpoint,
    ticket: &MemoraHandoffTicket,
    actor: &str,
    session: &str,
    capabilities: &[String],
) -> Result<FetchResult> {
    let connection = connect(endpoint, ticket.endpoint_addr.clone(), HANDOFF_ALPN).await?;
    let (mut send, mut recv) = connection
        .open_bi()
        .await
        .map_err(|error| anyhow::anyhow!("open stream: {error}"))?;
    let idempotency_key = ticket.portable_id.clone();
    write_json(
        &mut send,
        &Handshake {
            portable_id: ticket.portable_id.clone(),
            one_time_secret: ticket.one_time_secret.clone(),
            idempotency_key: idempotency_key.clone(),
        },
    )
    .await?;
    match read_json::<RpcReply>(&mut recv, MAX_ENVELOPE_BYTES * 2).await? {
        RpcReply::Envelope { bytes_b64 } => {
            let bytes =
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, bytes_b64)
                    .context("envelope is not valid base64")?;
            let envelope = verify_p2p_envelope_bytes(&bytes, &ticket.envelope_digest)?;
            ensure!(
                envelope.payload.portable_id == ticket.portable_id,
                "envelope portable_id mismatch"
            );
            enforce_target(&envelope, actor, capabilities)?;
            let key = idempotency_key;
            let mut acks = Vec::new();
            let mut lifecycle = HandoffStatus::Open;
            for action in [HandoffAckAction::Accept, HandoffAckAction::Consume] {
                let ack = HandoffAck {
                    action: action.clone(),
                    idempotency_key: key.clone(),
                    portable_id: envelope.payload.portable_id.clone(),
                    envelope_digest: envelope.digest.clone(),
                    actor: actor.to_string(),
                    session: session.to_string(),
                    capabilities: capabilities.to_vec(),
                };
                write_json(&mut send, &ack).await?;
                match read_json::<RpcReply>(&mut recv, 8_192).await? {
                    RpcReply::Ack { lifecycle: next } => {
                        lifecycle = next;
                        acks.push(ack);
                    }
                    RpcReply::Error { message } => anyhow::bail!(message),
                    RpcReply::Envelope { .. } => anyhow::bail!("unexpected envelope reply"),
                }
            }
            send.finish()
                .map_err(|error| anyhow::anyhow!("finish: {error}"))?;
            Ok(FetchResult {
                envelope,
                acks,
                lifecycle,
            })
        }
        RpcReply::Error { message } => anyhow::bail!(message),
        RpcReply::Ack { .. } => anyhow::bail!("unexpected ack before envelope"),
    }
}

pub fn import_p2p_envelope(
    store: &HandoffStore<'_>,
    envelope: &HandoffEnvelope,
    now: i64,
) -> Result<crate::model::Handoff> {
    verify_envelope(envelope)?;
    ids::portable_id(&envelope.payload.portable_id)?;
    let imported = store.import_payload(envelope.payload.clone(), now)?;
    ensure!(
        imported.portable_id == envelope.payload.portable_id,
        "imported portable_id mismatch"
    );
    if let (Some(existing), Some(incoming)) = (
        imported.idempotency_key.as_deref(),
        envelope.payload.idempotency_key.as_deref(),
    ) {
        ensure!(existing == incoming, "idempotency_key mismatch");
    }
    Ok(imported)
}
