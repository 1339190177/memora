//! Optional iroh transport for one-shot handoff and collaborative sessions.
//!
//! Session state stays in [`session`]: a single coordinator assigns global `seq`
//! and `lease_epoch`. This module only moves tickets, envelopes, and signed events.

mod endpoint;
mod frame;
mod fsutil;
mod handoff_rpc;
mod ids;
mod resume;
mod session;
mod session_sync;
mod ticket;

pub use endpoint::{
    EndpointDiagnostics, EndpointOptions, bind_endpoint, close_endpoint, diagnostics,
    generate_secret_key, wait_for_direct_addr, wait_until_online,
};
pub use frame::{
    CONNECT_TIMEOUT, MAX_AUTH_FAILURES, MAX_ENVELOPE_BYTES, MAX_FRAME_BYTES, MAX_SYNC_BYTES,
    MAX_SYNC_EVENTS, ONLINE_RPC_TIMEOUT, ONLINE_TIMEOUT, RPC_TIMEOUT,
};
pub use fsutil::{
    default_coordinator_identity_path, default_p2p_dir, default_peer_identity_path,
    default_session_state_path, load_or_create_secret_key, load_secret_key, store_secret_key,
    write_private_file,
};
pub use handoff_rpc::{
    FetchOptions, FetchResult, HANDOFF_ALPN, HandoffAck, HandoffAckAction, ServeHandle,
    ServeOptions, fetch_handoff, fetch_handoff_with_offline, fetch_handoff_with_options,
    import_p2p_envelope, serve_handoff,
};
pub use resume::{
    P2pResumeReport, resume_after_p2p, untrusted_p2p_safety, verify_p2p_envelope_bytes,
    workspace_blocks_resume,
};
pub use session::{
    LeaseSnapshot, PeerIdentity, PersistedCoordinator, SessionCoordinator, SessionEvent,
    SessionEventKind, SessionKey, SessionReplica, SessionRequest, SessionSyncRequest, verify_event,
};
pub use session_sync::{
    SESSION_ALPN, SessionClient, SessionConnectOptions, SessionHost, SessionServeOptions,
    resolve_state_file, serve_session, serve_session_with_offline, serve_session_with_options,
    test_passphrase, validate_passphrase,
};
pub use ticket::{MemoraHandoffTicket, MemoraSessionTicket, SESSION_TICKET_PREFIX, TICKET_PREFIX};
