//! Optional iroh transport for one-shot handoff and collaborative sessions.
//!
//! Session state stays in [`session`]: a single coordinator assigns global `seq`
//! and `lease_epoch`. This module only moves tickets, envelopes, and signed events.

mod endpoint;
mod frame;
mod handoff_rpc;
mod ids;
mod resume;
mod session;
mod session_sync;
mod ticket;

pub use endpoint::{
    EndpointOptions, bind_endpoint, close_endpoint, generate_secret_key, wait_for_direct_addr,
};
pub use frame::{MAX_ENVELOPE_BYTES, MAX_FRAME_BYTES, MAX_SYNC_BYTES, MAX_SYNC_EVENTS};
pub use handoff_rpc::{
    FetchResult, HANDOFF_ALPN, HandoffAck, HandoffAckAction, ServeHandle, ServeOptions,
    fetch_handoff, fetch_handoff_with_offline, import_p2p_envelope, serve_handoff,
};
pub use resume::{
    P2pResumeReport, resume_after_p2p, untrusted_p2p_safety, verify_p2p_envelope_bytes,
    workspace_blocks_resume,
};
pub use session::{
    LeaseSnapshot, PeerIdentity, SessionCoordinator, SessionEvent, SessionEventKind, SessionKey,
    SessionReplica, SessionRequest, SessionSyncRequest, verify_event,
};
pub use session_sync::{
    SESSION_ALPN, SessionClient, SessionHost, serve_session, serve_session_with_offline,
};
pub use ticket::{MemoraHandoffTicket, TICKET_PREFIX};
