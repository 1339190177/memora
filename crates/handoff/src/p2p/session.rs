use super::ids::{self, endpoint_id_from_hex, endpoint_id_hex};
use crate::domain::{DEFAULT_LEASE_SECS, HandoffResult, validate_result};
use anyhow::{Context as _, Result, ensure};
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PeerIdentity {
    pub endpoint_id: String,
    pub agent_label: String,
    pub session_ref_id: String,
}

impl PeerIdentity {
    pub fn new(
        endpoint_id: impl Into<String>,
        agent_label: impl Into<String>,
        session_ref_id: impl Into<String>,
    ) -> Result<Self> {
        let identity = Self {
            endpoint_id: endpoint_id.into(),
            agent_label: agent_label.into(),
            session_ref_id: session_ref_id.into(),
        };
        identity.validate()?;
        Ok(identity)
    }

    pub fn validate(&self) -> Result<()> {
        endpoint_id_from_hex(&self.endpoint_id)?;
        ids::agent_label(&self.agent_label)?;
        ids::session_ref_id(&self.session_ref_id)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEventKind {
    SessionCreated {
        coordinator_id: String,
    },
    HandoffUpdated {
        portable_id: String,
        envelope_digest: String,
        status: String,
        lease_epoch: u64,
    },
    LeaseAcquired {
        owner: PeerIdentity,
        lease_epoch: u64,
        lease_until: i64,
    },
    LeaseRenewed {
        owner: PeerIdentity,
        lease_epoch: u64,
        lease_until: i64,
    },
    LeaseReleased {
        owner: PeerIdentity,
        lease_epoch: u64,
    },
    Heartbeat {
        owner: PeerIdentity,
        lease_epoch: u64,
        heartbeat_at: i64,
    },
    ProgressNote {
        owner: PeerIdentity,
        lease_epoch: u64,
        note: String,
    },
    HandoffCompleted {
        owner: PeerIdentity,
        lease_epoch: u64,
        outcome: String,
        result: HandoffResult,
    },
}

impl SessionEventKind {
    pub fn lease_epoch(&self) -> Option<u64> {
        match self {
            Self::LeaseAcquired { lease_epoch, .. }
            | Self::LeaseRenewed { lease_epoch, .. }
            | Self::LeaseReleased { lease_epoch, .. }
            | Self::Heartbeat { lease_epoch, .. }
            | Self::ProgressNote { lease_epoch, .. }
            | Self::HandoffCompleted { lease_epoch, .. }
            | Self::HandoffUpdated { lease_epoch, .. } => Some(*lease_epoch),
            Self::SessionCreated { .. } => None,
        }
    }

    pub fn event_type(&self) -> &'static str {
        match self {
            Self::SessionCreated { .. } => "session_created",
            Self::HandoffUpdated { .. } => "handoff_updated",
            Self::LeaseAcquired { .. } => "lease_acquired",
            Self::LeaseRenewed { .. } => "lease_renewed",
            Self::LeaseReleased { .. } => "lease_released",
            Self::Heartbeat { .. } => "heartbeat",
            Self::ProgressNote { .. } => "progress_note",
            Self::HandoffCompleted { .. } => "handoff_completed",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionEvent {
    pub session_id: String,
    pub seq: u64,
    pub author: PeerIdentity,
    pub coordinator_id: String,
    pub timestamp: i64,
    pub kind: SessionEventKind,
    pub signature: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct LeaseSnapshot {
    pub lease_owner: Option<PeerIdentity>,
    pub lease_epoch: u64,
    pub lease_until: Option<i64>,
    pub heartbeat_at: Option<i64>,
    #[serde(default)]
    pub completed: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionSyncRequest {
    pub session_id: String,
    pub after_seq: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum SessionReply {
    Ready,
    Event { event: Box<SessionEvent> },
    Events { events: Vec<SessionEvent> },
    Error { message: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct SessionAuth {
    pub passphrase: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SessionRequest {
    Create {
        session_id: String,
        author: PeerIdentity,
    },
    Acquire {
        session_id: String,
        owner: PeerIdentity,
        ttl_secs: Option<u64>,
    },
    Renew {
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        ttl_secs: Option<u64>,
    },
    Release {
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
    },
    Heartbeat {
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
    },
    Progress {
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        note: String,
    },
    Complete {
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        outcome: String,
        result: HandoffResult,
    },
    HandoffUpdated {
        session_id: String,
        author: PeerIdentity,
        portable_id: String,
        envelope_digest: String,
        status: String,
        lease_epoch: u64,
    },
    Sync(SessionSyncRequest),
}

impl SessionRequest {
    pub fn session_id(&self) -> &str {
        match self {
            Self::Create { session_id, .. }
            | Self::Acquire { session_id, .. }
            | Self::Renew { session_id, .. }
            | Self::Release { session_id, .. }
            | Self::Heartbeat { session_id, .. }
            | Self::Progress { session_id, .. }
            | Self::Complete { session_id, .. }
            | Self::HandoffUpdated { session_id, .. } => session_id,
            Self::Sync(request) => &request.session_id,
        }
    }

    fn claimed_endpoint(&self) -> Option<&str> {
        match self {
            Self::Create { author, .. } | Self::HandoffUpdated { author, .. } => {
                Some(&author.endpoint_id)
            }
            Self::Acquire { owner, .. }
            | Self::Renew { owner, .. }
            | Self::Release { owner, .. }
            | Self::Heartbeat { owner, .. }
            | Self::Progress { owner, .. }
            | Self::Complete { owner, .. } => Some(&owner.endpoint_id),
            Self::Sync(_) => None,
        }
    }
}

#[derive(Clone)]
pub struct SessionKey {
    secret: SecretKey,
}

impl SessionKey {
    pub fn generate() -> Self {
        Self {
            secret: SecretKey::generate(),
        }
    }

    pub fn from_secret(secret: SecretKey) -> Self {
        Self { secret }
    }

    pub fn secret(&self) -> &SecretKey {
        &self.secret
    }

    pub fn public(&self) -> PublicKey {
        self.secret.public()
    }

    pub fn endpoint_id(&self) -> String {
        endpoint_id_hex(self.secret.public())
    }

    pub fn sign(&self, message: &[u8]) -> String {
        ids::hex_encode(&self.secret.sign(message).to_bytes())
    }
}

#[derive(Clone)]
struct CoordClock {
    origin: Instant,
    skew: Arc<Mutex<Duration>>,
}

impl CoordClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            skew: Arc::new(Mutex::new(Duration::ZERO)),
        }
    }

    fn elapsed(&self) -> Duration {
        self.origin.elapsed() + *self.skew.lock().expect("clock")
    }

    fn advance(&self, delta: Duration) {
        *self.skew.lock().expect("clock") += delta;
    }
}

struct LeaseState {
    owner: Option<PeerIdentity>,
    epoch: u64,
    deadline: Option<Duration>,
    lease_until: Option<i64>,
    heartbeat_at: Option<i64>,
}

impl LeaseState {
    fn snapshot(&self) -> LeaseSnapshot {
        LeaseSnapshot {
            lease_owner: self.owner.clone(),
            lease_epoch: self.epoch,
            lease_until: self.lease_until,
            heartbeat_at: self.heartbeat_at,
            completed: false,
        }
    }

    fn active(&self, now: Duration) -> bool {
        self.owner.is_some() && self.deadline.is_some_and(|deadline| now < deadline)
    }
}

struct SessionLog {
    events: Vec<SessionEvent>,
    lease: LeaseState,
    completed: bool,
    creator: PeerIdentity,
    handoffs: HashMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PersistedLease {
    pub owner: Option<PeerIdentity>,
    pub epoch: u64,
    pub lease_until: Option<i64>,
    pub heartbeat_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PersistedSession {
    pub session_id: String,
    pub events: Vec<SessionEvent>,
    pub lease: PersistedLease,
    pub completed: bool,
    pub creator: PeerIdentity,
    pub handoffs: HashMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PersistedCoordinator {
    pub version: u32,
    pub coordinator_id: String,
    pub passphrase_verifier: super::ids::PassphraseVerifier,
    pub sessions: Vec<PersistedSession>,
}

pub struct SessionCoordinator {
    key: SessionKey,
    clock: CoordClock,
    sessions: Mutex<HashMap<String, SessionLog>>,
}

impl SessionCoordinator {
    pub fn new(key: SessionKey) -> Self {
        Self {
            key,
            clock: CoordClock::new(),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn coordinator_id(&self) -> String {
        self.key.endpoint_id()
    }

    pub fn secret_key(&self) -> SecretKey {
        self.key.secret().clone()
    }

    pub fn public_key(&self) -> PublicKey {
        self.key.public()
    }

    /// Test-only monotonic clock advance. Lease expiry never uses wall clocks.
    pub fn advance_clock(&self, delta: Duration) {
        self.clock.advance(delta);
    }

    pub fn apply(&self, verified_endpoint: &str, request: SessionRequest) -> Result<SessionEvent> {
        ids::session_id(request.session_id())?;
        if let Some(claimed) = request.claimed_endpoint() {
            ensure!(
                claimed == verified_endpoint,
                "request endpoint_id does not match the verified peer identity"
            );
        }
        match request {
            SessionRequest::Sync(_) => anyhow::bail!("sync is not a mutating request"),
            SessionRequest::Create { session_id, author } => self.create(session_id, author),
            SessionRequest::Acquire {
                session_id,
                owner,
                ttl_secs,
            } => self.acquire(session_id, owner, ttl_secs),
            SessionRequest::Renew {
                session_id,
                owner,
                lease_epoch,
                ttl_secs,
            } => self.renew(session_id, owner, lease_epoch, ttl_secs),
            SessionRequest::Release {
                session_id,
                owner,
                lease_epoch,
            } => self.release(session_id, owner, lease_epoch),
            SessionRequest::Heartbeat {
                session_id,
                owner,
                lease_epoch,
            } => self.heartbeat(session_id, owner, lease_epoch),
            SessionRequest::Progress {
                session_id,
                owner,
                lease_epoch,
                note,
            } => self.progress(session_id, owner, lease_epoch, note),
            SessionRequest::Complete {
                session_id,
                owner,
                lease_epoch,
                outcome,
                result,
            } => self.complete(session_id, owner, lease_epoch, outcome, result),
            SessionRequest::HandoffUpdated {
                session_id,
                author,
                portable_id,
                envelope_digest,
                status,
                lease_epoch,
            } => self.handoff_updated(
                session_id,
                author,
                portable_id,
                envelope_digest,
                status,
                lease_epoch,
            ),
        }
    }

    pub fn sync(&self, request: &SessionSyncRequest) -> Result<Vec<SessionEvent>> {
        ids::session_id(&request.session_id)?;
        let sessions = self.sessions.lock().expect("sessions");
        let log = sessions
            .get(&request.session_id)
            .context("session not found")?;
        let mut page = Vec::new();
        for event in log
            .events
            .iter()
            .filter(|event| event.seq > request.after_seq)
        {
            if page.len() >= super::frame::MAX_SYNC_EVENTS {
                break;
            }
            page.push(event.clone());
            let encoded = serde_json::to_vec(&SessionReply::Events {
                events: page.clone(),
            })?;
            if encoded.len() > super::frame::MAX_SYNC_BYTES {
                page.pop();
                ensure!(
                    !page.is_empty() || event_fits_alone(event)?,
                    "session event exceeds sync byte budget"
                );
                break;
            }
        }
        Ok(page)
    }

    pub fn snapshot(&self, verifier: &super::ids::PassphraseVerifier) -> PersistedCoordinator {
        let sessions = self.sessions.lock().expect("sessions");
        PersistedCoordinator {
            version: 2,
            coordinator_id: self.coordinator_id(),
            passphrase_verifier: verifier.clone(),
            sessions: sessions
                .iter()
                .map(|(session_id, log)| PersistedSession {
                    session_id: session_id.clone(),
                    events: log.events.clone(),
                    lease: PersistedLease {
                        owner: log.lease.owner.clone(),
                        epoch: log.lease.epoch,
                        lease_until: log.lease.lease_until,
                        heartbeat_at: log.lease.heartbeat_at,
                    },
                    completed: log.completed,
                    creator: log.creator.clone(),
                    handoffs: log.handoffs.clone(),
                })
                .collect(),
        }
    }

    pub fn restore(key: SessionKey, persisted: PersistedCoordinator) -> Result<Self> {
        ensure!(persisted.version == 2, "unsupported session state version");
        super::ids::parse_verifier(&persisted.passphrase_verifier)?;
        ensure!(
            persisted.coordinator_id == key.endpoint_id(),
            "persisted coordinator_id does not match the loaded identity"
        );
        let coordinator = Self::new(key);
        let now = ids::unix_now();
        let elapsed = coordinator.clock.elapsed();
        let mut sessions = coordinator.sessions.lock().expect("sessions");
        for persisted_session in persisted.sessions {
            ids::session_id(&persisted_session.session_id)?;
            persisted_session.creator.validate()?;
            let remaining = persisted_session
                .lease
                .lease_until
                .and_then(|until| until.checked_sub(now))
                .filter(|secs| *secs > 0)
                .map(|secs| Duration::from_secs(secs as u64));
            let active = persisted_session.lease.owner.is_some() && remaining.is_some();
            sessions.insert(
                persisted_session.session_id,
                SessionLog {
                    events: persisted_session.events,
                    lease: LeaseState {
                        owner: if active {
                            persisted_session.lease.owner
                        } else {
                            None
                        },
                        epoch: persisted_session.lease.epoch,
                        deadline: remaining.map(|ttl| elapsed + ttl),
                        lease_until: if active {
                            persisted_session.lease.lease_until
                        } else {
                            None
                        },
                        heartbeat_at: persisted_session.lease.heartbeat_at,
                    },
                    completed: persisted_session.completed,
                    creator: persisted_session.creator,
                    handoffs: persisted_session.handoffs,
                },
            );
        }
        drop(sessions);
        Ok(coordinator)
    }

    pub fn persist_to(&self, path: &Path, verifier: &super::ids::PassphraseVerifier) -> Result<()> {
        let snapshot = self.snapshot(verifier);
        let bytes = serde_json::to_vec_pretty(&snapshot)?;
        super::fsutil::write_private_file(path, &bytes)
    }

    pub fn load_from(
        path: &Path,
        key: SessionKey,
    ) -> Result<(Self, super::ids::PassphraseVerifier)> {
        let raw = super::fsutil::read_to_string(path)?;
        ensure!(
            !raw.contains("\"passphrase\":"),
            "session state must not contain a plaintext passphrase"
        );
        let persisted: PersistedCoordinator =
            serde_json::from_str(&raw).context("session state JSON is invalid")?;
        let verifier = persisted.passphrase_verifier.clone();
        Ok((Self::restore(key, persisted)?, verifier))
    }

    pub fn has_session(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .expect("sessions")
            .contains_key(session_id)
    }

    pub fn lease(&self, session_id: &str) -> Result<LeaseSnapshot> {
        let sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get(session_id).context("session not found")?;
        let mut snapshot = log.lease.snapshot();
        snapshot.completed = log.completed;
        Ok(snapshot)
    }

    fn create(&self, session_id: String, author: PeerIdentity) -> Result<SessionEvent> {
        author.validate()?;
        let mut sessions = self.sessions.lock().expect("sessions");
        ensure!(
            !sessions.contains_key(&session_id),
            "session already exists"
        );
        let event = self.sign_event(
            &session_id,
            1,
            author,
            SessionEventKind::SessionCreated {
                coordinator_id: self.coordinator_id(),
            },
        )?;
        sessions.insert(
            session_id,
            SessionLog {
                events: vec![event.clone()],
                lease: LeaseState {
                    owner: None,
                    epoch: 0,
                    deadline: None,
                    lease_until: None,
                    heartbeat_at: None,
                },
                completed: false,
                creator: event.author.clone(),
                handoffs: HashMap::new(),
            },
        );
        Ok(event)
    }

    fn acquire(
        &self,
        session_id: String,
        owner: PeerIdentity,
        ttl_secs: Option<u64>,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        let ttl = ttl_duration(ttl_secs)?;
        let now_mono = self.clock.elapsed();
        let display_until = ids::unix_now() + ttl.as_secs() as i64;
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        ensure!(!log.completed, "session is completed");
        if log.lease.active(now_mono) {
            let current = log.lease.owner.as_ref().expect("active lease owner");
            ensure!(current == &owner, "lease is held by another peer identity");
        }
        log.lease.epoch = log.lease.epoch.saturating_add(1);
        log.lease.owner = Some(owner.clone());
        log.lease.deadline = Some(now_mono + ttl);
        log.lease.lease_until = Some(display_until);
        log.lease.heartbeat_at = Some(ids::unix_now());
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::LeaseAcquired {
                owner,
                lease_epoch: log.lease.epoch,
                lease_until: display_until,
            },
        )?;
        log.events.push(event.clone());
        Ok(event)
    }

    fn renew(
        &self,
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        ttl_secs: Option<u64>,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        let ttl = ttl_duration(ttl_secs)?;
        let now_mono = self.clock.elapsed();
        let display_until = ids::unix_now() + ttl.as_secs() as i64;
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        self.require_fenced_owner(log, &owner, lease_epoch, now_mono)?;
        log.lease.deadline = Some(now_mono + ttl);
        log.lease.lease_until = Some(display_until);
        log.lease.heartbeat_at = Some(ids::unix_now());
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::LeaseRenewed {
                owner,
                lease_epoch,
                lease_until: display_until,
            },
        )?;
        log.events.push(event.clone());
        Ok(event)
    }

    fn release(
        &self,
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        let now_mono = self.clock.elapsed();
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        self.require_fenced_owner(log, &owner, lease_epoch, now_mono)?;
        log.lease.owner = None;
        log.lease.deadline = None;
        log.lease.lease_until = None;
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::LeaseReleased { owner, lease_epoch },
        )?;
        log.events.push(event.clone());
        Ok(event)
    }

    fn heartbeat(
        &self,
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        let now_mono = self.clock.elapsed();
        let heartbeat_at = ids::unix_now();
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        self.require_fenced_owner(log, &owner, lease_epoch, now_mono)?;
        log.lease.heartbeat_at = Some(heartbeat_at);
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::Heartbeat {
                owner,
                lease_epoch,
                heartbeat_at,
            },
        )?;
        log.events.push(event.clone());
        Ok(event)
    }

    fn progress(
        &self,
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        note: String,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        crate::validate::text(&note, "progress note", 2_000, true)?;
        let now_mono = self.clock.elapsed();
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        self.require_fenced_owner(log, &owner, lease_epoch, now_mono)?;
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::ProgressNote {
                owner,
                lease_epoch,
                note,
            },
        )?;
        log.events.push(event.clone());
        Ok(event)
    }

    fn complete(
        &self,
        session_id: String,
        owner: PeerIdentity,
        lease_epoch: u64,
        outcome: String,
        result: HandoffResult,
    ) -> Result<SessionEvent> {
        owner.validate()?;
        validate_result(&outcome, &result)?;
        let now_mono = self.clock.elapsed();
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        self.require_fenced_owner(log, &owner, lease_epoch, now_mono)?;
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            owner.clone(),
            SessionEventKind::HandoffCompleted {
                owner,
                lease_epoch,
                outcome,
                result,
            },
        )?;
        log.events.push(event.clone());
        log.completed = true;
        log.lease.owner = None;
        log.lease.deadline = None;
        log.lease.lease_until = None;
        Ok(event)
    }

    fn handoff_updated(
        &self,
        session_id: String,
        author: PeerIdentity,
        portable_id: String,
        envelope_digest: String,
        status: String,
        lease_epoch: u64,
    ) -> Result<SessionEvent> {
        author.validate()?;
        ids::portable_id(&portable_id)?;
        ensure!(
            envelope_digest.starts_with("blake3:"),
            "envelope digest is invalid"
        );
        ensure!(
            matches!(
                status.as_str(),
                "open" | "accepted" | "consumed" | "cancelled" | "expired"
            ),
            "unknown handoff status"
        );
        let now_mono = self.clock.elapsed();
        let mut sessions = self.sessions.lock().expect("sessions");
        let log = sessions.get_mut(&session_id).context("session not found")?;
        ensure!(!log.completed, "session is completed");
        if log.lease.active(now_mono) {
            self.require_fenced_owner(log, &author, lease_epoch, now_mono)?;
        } else {
            ensure!(
                log.creator == author,
                "only the session creator or active lease owner can update handoff state"
            );
            ensure!(
                lease_epoch == log.lease.epoch,
                "stale lease_epoch fencing token"
            );
        }
        if let Some(current) = log.handoffs.get(&portable_id) {
            ensure!(
                !is_terminal_handoff_status(current) || current == &status,
                "terminal handoff state is irreversible"
            );
        }
        let seq = next_seq(log)?;
        let event = self.sign_event(
            &session_id,
            seq,
            author,
            SessionEventKind::HandoffUpdated {
                portable_id: portable_id.clone(),
                envelope_digest,
                status: status.clone(),
                lease_epoch,
            },
        )?;
        log.events.push(event.clone());
        log.handoffs.insert(portable_id, status);
        Ok(event)
    }

    fn require_fenced_owner(
        &self,
        log: &SessionLog,
        owner: &PeerIdentity,
        lease_epoch: u64,
        now_mono: Duration,
    ) -> Result<()> {
        ensure!(!log.completed, "session is completed");
        ensure!(log.lease.active(now_mono), "lease is not active");
        let current = log.lease.owner.as_ref().context("lease owner missing")?;
        ensure!(current == owner, "lease owner identity does not match");
        ensure!(
            log.lease.epoch == lease_epoch,
            "stale lease_epoch fencing token"
        );
        Ok(())
    }

    fn sign_event(
        &self,
        session_id: &str,
        seq: u64,
        author: PeerIdentity,
        kind: SessionEventKind,
    ) -> Result<SessionEvent> {
        let mut event = SessionEvent {
            session_id: session_id.to_string(),
            seq,
            author,
            coordinator_id: self.coordinator_id(),
            timestamp: ids::unix_now(),
            kind,
            signature: String::new(),
        };
        event.signature = self.key.sign(&unsigned_bytes(&event)?);
        Ok(event)
    }
}

#[derive(Default)]
pub struct SessionReplica {
    pub session_id: String,
    pub events: Vec<SessionEvent>,
    pub lease: LeaseSnapshot,
}

impl SessionReplica {
    pub fn ingest(&mut self, coordinator: PublicKey, events: &[SessionEvent]) -> Result<()> {
        for event in events {
            self.ingest_one(coordinator, event)?;
        }
        Ok(())
    }

    pub fn ingest_one(&mut self, coordinator: PublicKey, event: &SessionEvent) -> Result<()> {
        ids::session_id(&event.session_id)?;
        verify_event(coordinator, event)?;
        if self.session_id.is_empty() {
            self.session_id = event.session_id.clone();
        }
        ensure!(
            event.session_id == self.session_id,
            "event session_id mismatch"
        );
        let expected = self.events.last().map(|item| item.seq + 1).unwrap_or(1);
        if event.seq < expected {
            return Ok(());
        }
        ensure!(event.seq == expected, "session event seq gap");
        apply_lease(&mut self.lease, event)?;
        self.events.push(event.clone());
        Ok(())
    }
}

pub fn verify_event(coordinator: PublicKey, event: &SessionEvent) -> Result<()> {
    ensure!(
        event.coordinator_id == endpoint_id_hex(coordinator),
        "event coordinator_id mismatch"
    );
    event.author.validate()?;
    let signature = parse_signature(&event.signature)?;
    coordinator
        .verify(&unsigned_bytes(event)?, &signature)
        .map_err(|_| anyhow::anyhow!("session event signature rejected"))?;
    Ok(())
}

fn apply_lease(lease: &mut LeaseSnapshot, event: &SessionEvent) -> Result<()> {
    match &event.kind {
        SessionEventKind::LeaseAcquired {
            owner,
            lease_epoch,
            lease_until,
        } => {
            lease.lease_owner = Some(owner.clone());
            lease.lease_epoch = *lease_epoch;
            lease.lease_until = Some(*lease_until);
            lease.heartbeat_at = Some(event.timestamp);
        }
        SessionEventKind::LeaseRenewed {
            lease_epoch,
            lease_until,
            ..
        } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
            lease.lease_until = Some(*lease_until);
            lease.heartbeat_at = Some(event.timestamp);
        }
        SessionEventKind::LeaseReleased { lease_epoch, .. } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
            lease.lease_owner = None;
            lease.lease_until = None;
        }
        SessionEventKind::Heartbeat {
            lease_epoch,
            heartbeat_at,
            ..
        } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
            lease.heartbeat_at = Some(*heartbeat_at);
        }
        SessionEventKind::ProgressNote { lease_epoch, .. } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
        }
        SessionEventKind::HandoffCompleted { lease_epoch, .. } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
            lease.lease_owner = None;
            lease.lease_until = None;
            lease.completed = true;
        }
        SessionEventKind::HandoffUpdated { lease_epoch, .. } => {
            ensure!(
                lease.lease_epoch == *lease_epoch,
                "replica saw mismatched lease_epoch"
            );
        }
        SessionEventKind::SessionCreated { .. } => {}
    }
    Ok(())
}

fn is_terminal_handoff_status(status: &str) -> bool {
    matches!(status, "consumed" | "cancelled" | "expired")
}

fn unsigned_bytes(event: &SessionEvent) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Unsigned<'a> {
        session_id: &'a str,
        seq: u64,
        author: &'a PeerIdentity,
        coordinator_id: &'a str,
        timestamp: i64,
        kind: &'a SessionEventKind,
    }
    Ok(serde_json::to_vec(&Unsigned {
        session_id: &event.session_id,
        seq: event.seq,
        author: &event.author,
        coordinator_id: &event.coordinator_id,
        timestamp: event.timestamp,
        kind: &event.kind,
    })?)
}

fn parse_signature(value: &str) -> Result<Signature> {
    let bytes = ids::hex_decode(value)?;
    ensure!(bytes.len() == 64, "signature must be 64 bytes");
    let mut raw = [0u8; 64];
    raw.copy_from_slice(&bytes);
    Ok(Signature::from_bytes(&raw))
}

fn event_fits_alone(event: &SessionEvent) -> Result<bool> {
    let encoded = serde_json::to_vec(&SessionReply::Events {
        events: vec![event.clone()],
    })?;
    Ok(encoded.len() <= super::frame::MAX_SYNC_BYTES)
}

fn next_seq(log: &SessionLog) -> Result<u64> {
    Ok(log.events.last().map(|event| event.seq + 1).unwrap_or(1))
}

fn ttl_duration(ttl_secs: Option<u64>) -> Result<Duration> {
    let secs = ttl_secs.unwrap_or(DEFAULT_LEASE_SECS as u64);
    ensure!((1..=86_400).contains(&secs), "lease ttl is out of range");
    Ok(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::HandoffResult;

    fn flip_signature_digit(signature: &mut String) {
        let last = signature.pop().unwrap_or('0');
        signature.push(if last == '0' { '1' } else { '0' });
    }

    fn identity(key: &SessionKey, label: &str) -> PeerIdentity {
        PeerIdentity::new(key.endpoint_id(), label, format!("sess-{label}")).unwrap()
    }

    #[test]
    fn coordinator_fences_stale_epoch_and_same_label() {
        let coord_key = SessionKey::generate();
        let coordinator = SessionCoordinator::new(coord_key);
        let a = SessionKey::generate();
        let b = SessionKey::generate();
        let owner_a = identity(&a, "codex");
        let owner_b = identity(&b, "codex");
        coordinator
            .apply(
                &owner_a.endpoint_id,
                SessionRequest::Create {
                    session_id: "sess_demo".into(),
                    author: owner_a.clone(),
                },
            )
            .unwrap();
        let acquired = coordinator
            .apply(
                &owner_a.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_demo".into(),
                    owner: owner_a.clone(),
                    ttl_secs: Some(1),
                },
            )
            .unwrap();
        assert_eq!(acquired.kind.lease_epoch(), Some(1));
        assert!(
            coordinator
                .apply(
                    &owner_b.endpoint_id,
                    SessionRequest::Acquire {
                        session_id: "sess_demo".into(),
                        owner: owner_b.clone(),
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
        coordinator.advance_clock(Duration::from_secs(2));
        let takeover = coordinator
            .apply(
                &owner_b.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_demo".into(),
                    owner: owner_b.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        assert_eq!(takeover.kind.lease_epoch(), Some(2));
        assert!(
            coordinator
                .apply(
                    &owner_a.endpoint_id,
                    SessionRequest::Renew {
                        session_id: "sess_demo".into(),
                        owner: owner_a.clone(),
                        lease_epoch: 1,
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner_a.endpoint_id,
                    SessionRequest::Progress {
                        session_id: "sess_demo".into(),
                        owner: owner_a.clone(),
                        lease_epoch: 1,
                        note: "stale".into(),
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner_a.endpoint_id,
                    SessionRequest::Complete {
                        session_id: "sess_demo".into(),
                        owner: owner_a.clone(),
                        lease_epoch: 1,
                        outcome: "continued".into(),
                        result: HandoffResult {
                            summary: "done".into(),
                            ..HandoffResult::default()
                        },
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn replica_rejects_tampered_signature() {
        let coord_key = SessionKey::generate();
        let coordinator = SessionCoordinator::new(coord_key.clone());
        let author = identity(&SessionKey::generate(), "codex");
        let event = coordinator
            .apply(
                &author.endpoint_id.clone(),
                SessionRequest::Create {
                    session_id: "sess_sig".into(),
                    author,
                },
            )
            .unwrap();
        let mut replica = SessionReplica::default();
        replica.ingest_one(coord_key.public(), &event).unwrap();
        let mut tampered = event;
        flip_signature_digit(&mut tampered.signature);
        assert!(replica.ingest_one(coord_key.public(), &tampered).is_err());
    }

    fn created_session(coordinator: &SessionCoordinator, owner: &PeerIdentity, session_id: &str) {
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Create {
                    session_id: session_id.into(),
                    author: owner.clone(),
                },
            )
            .unwrap();
    }

    #[test]
    fn completed_session_rejects_later_mutations() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let owner = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &owner, "sess_done");
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_done".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Complete {
                    session_id: "sess_done".into(),
                    owner: owner.clone(),
                    lease_epoch: 1,
                    outcome: "continued".into(),
                    result: HandoffResult {
                        summary: "done".into(),
                        ..HandoffResult::default()
                    },
                },
            )
            .unwrap();
        let lease = coordinator.lease("sess_done").unwrap();
        assert!(lease.lease_owner.is_none());
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id,
                    SessionRequest::Acquire {
                        session_id: "sess_done".into(),
                        owner: owner.clone(),
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id,
                    SessionRequest::Renew {
                        session_id: "sess_done".into(),
                        owner: owner.clone(),
                        lease_epoch: 1,
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id,
                    SessionRequest::Progress {
                        session_id: "sess_done".into(),
                        owner: owner.clone(),
                        lease_epoch: 1,
                        note: "late".into(),
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id,
                    SessionRequest::Complete {
                        session_id: "sess_done".into(),
                        owner: owner.clone(),
                        lease_epoch: 1,
                        outcome: "continued".into(),
                        result: HandoffResult {
                            summary: "again".into(),
                            ..HandoffResult::default()
                        },
                    },
                )
                .is_err()
        );
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id.clone(),
                    SessionRequest::HandoffUpdated {
                        session_id: "sess_done".into(),
                        author: owner,
                        portable_id: "ho_abcd".into(),
                        envelope_digest: "blake3:00".into(),
                        status: "open".into(),
                        lease_epoch: 1,
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn same_endpoint_different_session_ref_is_exclusive() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let key = SessionKey::generate();
        let first = PeerIdentity::new(key.endpoint_id(), "codex", "sess-1").unwrap();
        let second = PeerIdentity::new(key.endpoint_id(), "codex", "sess-2").unwrap();
        created_session(&coordinator, &first, "sess_parallel");
        coordinator
            .apply(
                &first.endpoint_id.clone(),
                SessionRequest::Acquire {
                    session_id: "sess_parallel".into(),
                    owner: first,
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        assert!(
            coordinator
                .apply(
                    &second.endpoint_id.clone(),
                    SessionRequest::Acquire {
                        session_id: "sess_parallel".into(),
                        owner: second,
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn forged_endpoint_id_is_rejected() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let real = identity(&SessionKey::generate(), "codex");
        let forged = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &real, "sess_forge");
        assert!(
            coordinator
                .apply(
                    &real.endpoint_id,
                    SessionRequest::Acquire {
                        session_id: "sess_forge".into(),
                        owner: forged,
                        ttl_secs: Some(30),
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn sync_pages_when_replica_lags_past_limit() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let owner = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &owner, "sess_page");
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_page".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(600),
                },
            )
            .unwrap();
        for index in 0..260 {
            coordinator
                .apply(
                    &owner.endpoint_id,
                    SessionRequest::Progress {
                        session_id: "sess_page".into(),
                        owner: owner.clone(),
                        lease_epoch: 1,
                        note: format!("n{index}"),
                    },
                )
                .unwrap();
        }
        let first = coordinator
            .sync(&SessionSyncRequest {
                session_id: "sess_page".into(),
                after_seq: 0,
            })
            .unwrap();
        assert_eq!(first.len(), super::super::frame::MAX_SYNC_EVENTS);
        let second = coordinator
            .sync(&SessionSyncRequest {
                session_id: "sess_page".into(),
                after_seq: first.last().unwrap().seq,
            })
            .unwrap();
        assert!(!second.is_empty());
        assert_eq!(first.len() + second.len(), 262);
        let encoded = serde_json::to_vec(&SessionReply::Events {
            events: first.clone(),
        })
        .unwrap();
        assert!(encoded.len() <= super::super::frame::MAX_SYNC_BYTES);
    }

    #[test]
    fn completing_one_session_or_portable_id_does_not_seal_another() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let owner = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &owner, "sess_one");
        created_session(&coordinator, &owner, "sess_two");
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_one".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::HandoffUpdated {
                    session_id: "sess_one".into(),
                    author: owner.clone(),
                    portable_id: "ho_aaaa".into(),
                    envelope_digest: "blake3:00".into(),
                    status: "consumed".into(),
                    lease_epoch: 1,
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::HandoffUpdated {
                    session_id: "sess_one".into(),
                    author: owner.clone(),
                    portable_id: "ho_bbbb".into(),
                    envelope_digest: "blake3:11".into(),
                    status: "open".into(),
                    lease_epoch: 1,
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Complete {
                    session_id: "sess_one".into(),
                    owner: owner.clone(),
                    lease_epoch: 1,
                    outcome: "continued".into(),
                    result: HandoffResult {
                        summary: "done".into(),
                        ..HandoffResult::default()
                    },
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_two".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Progress {
                    session_id: "sess_two".into(),
                    owner: owner.clone(),
                    lease_epoch: 1,
                    note: "still open".into(),
                },
            )
            .unwrap();
        assert!(coordinator.lease("sess_one").unwrap().completed);
        assert!(!coordinator.lease("sess_two").unwrap().completed);
    }

    #[test]
    fn persisted_state_reloads_history_and_fencing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-state.json");
        let key = SessionKey::generate();
        let coordinator = SessionCoordinator::new(key.clone());
        let owner = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &owner, "sess_persist");
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_persist".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        let verifier = super::super::ids::PassphraseVerifier::generate("passphrase-one").unwrap();
        coordinator.persist_to(&path, &verifier).unwrap();
        let persisted = std::fs::read_to_string(&path).unwrap();
        assert!(!persisted.contains("passphrase-one"));
        assert!(!persisted.contains("\"passphrase\":"));
        let (restored, loaded) = SessionCoordinator::load_from(&path, key).unwrap();
        assert!(loaded.verify("passphrase-one"));
        assert!(!loaded.verify("wrong-passphrase-value"));
        let events = restored
            .sync(&SessionSyncRequest {
                session_id: "sess_persist".into(),
                after_seq: 0,
            })
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(restored.lease("sess_persist").unwrap().lease_epoch, 1);
        restored
            .apply(
                &owner.endpoint_id,
                SessionRequest::Progress {
                    session_id: "sess_persist".into(),
                    owner: owner.clone(),
                    lease_epoch: 1,
                    note: "after restart".into(),
                },
            )
            .unwrap();
    }

    #[test]
    fn complete_rejects_passed_verification_without_evidence() {
        let coordinator = SessionCoordinator::new(SessionKey::generate());
        let owner = identity(&SessionKey::generate(), "codex");
        created_session(&coordinator, &owner, "sess_verify");
        coordinator
            .apply(
                &owner.endpoint_id,
                SessionRequest::Acquire {
                    session_id: "sess_verify".into(),
                    owner: owner.clone(),
                    ttl_secs: Some(30),
                },
            )
            .unwrap();
        assert!(
            coordinator
                .apply(
                    &owner.endpoint_id.clone(),
                    SessionRequest::Complete {
                        session_id: "sess_verify".into(),
                        owner,
                        lease_epoch: 1,
                        outcome: "continued".into(),
                        result: HandoffResult {
                            summary: "claimed pass".into(),
                            verification: vec![crate::domain::VerificationItem {
                                name: "unit".into(),
                                status: "passed".into(),
                                execution_ref: None,
                                commit: None,
                            }],
                            ..HandoffResult::default()
                        },
                    },
                )
                .is_err()
        );
    }
}
