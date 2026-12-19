use anyhow::{Context as _, Result, ensure};
use clap::{Args, Subcommand};
use memora::MemoraService;
use memora::handoff::p2p::{
    FetchOptions, MemoraHandoffTicket, MemoraSessionTicket, ServeOptions, SessionClient,
    SessionConnectOptions, SessionKey, SessionRequest, SessionServeOptions,
    default_coordinator_identity_path, default_peer_identity_path, fetch_handoff_with_options,
    load_or_create_secret_key, resolve_state_file, resume_after_p2p, serve_handoff,
    serve_session_with_offline, serve_session_with_options, validate_passphrase,
    write_private_file,
};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum P2pCmd {
    /// Serve a handoff envelope over iroh and print a one-shot ticket.
    Serve {
        id: String,
        #[arg(long, default_value_t = 600)]
        ttl: i64,
        /// Bind loopback and disable public relay/discovery.
        #[arg(long)]
        offline: bool,
        /// Optional self-hosted iroh relay URL for online mode.
        #[arg(long)]
        relay_url: Option<String>,
        /// Write the ticket to this path with owner-only permissions.
        #[arg(long)]
        ticket_out: Option<PathBuf>,
        /// Print structured JSON diagnostics instead of a bare ticket.
        #[arg(long)]
        json: bool,
    },
    /// Fetch a handoff ticket, verify the envelope, and ack accept/consume.
    Fetch {
        ticket: String,
        #[arg(long, default_value = "claude")]
        actor: String,
        #[arg(long, default_value = "p2p-successor")]
        session: String,
        #[arg(long = "capability")]
        capabilities: Vec<String>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        resume: bool,
        /// Bind loopback and disable public relay/discovery.
        #[arg(long)]
        offline: bool,
        /// Optional self-hosted iroh relay URL for online mode.
        #[arg(long)]
        relay_url: Option<String>,
        /// Persistent Ed25519 identity used for retries.
        #[arg(long)]
        identity: Option<PathBuf>,
    },
    /// Collaborative session commands against a local or remote coordinator.
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
}

#[derive(Subcommand)]
pub enum SessionCmd {
    /// Run an in-process coordinator + two-peer lease demo on loopback.
    Demo {
        /// Bind loopback and disable public relay/discovery.
        #[arg(long, hide = true)]
        offline: bool,
    },
    /// Start a live collaborative session coordinator and print a ticket.
    #[command(visible_alias = "host")]
    Serve {
        #[command(flatten)]
        net: NetArgs,
        /// Optional passphrase; a strong random value is generated when omitted.
        #[arg(long)]
        passphrase: Option<String>,
        /// Write the session ticket to this path with owner-only permissions.
        #[arg(long)]
        ticket_out: Option<PathBuf>,
        /// Persist coordinator session log/state to this file.
        #[arg(long)]
        state_file: Option<PathBuf>,
        /// Persist coordinator session log/state under this directory.
        #[arg(long)]
        state_dir: Option<PathBuf>,
        /// Create this session immediately after the coordinator starts.
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long, default_value = "coordinator")]
        agent_label: String,
        #[arg(long, default_value = "coordinator")]
        session_ref: String,
        /// Print structured JSON diagnostics.
        #[arg(long)]
        json: bool,
    },
    /// Create a session on a remote coordinator.
    Create {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
    },
    /// Show the current lease snapshot for a session.
    Status {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
    },
    /// Acquire, renew, or release a collaborative lease.
    Lease {
        #[command(subcommand)]
        action: LeaseCmd,
    },
    /// Append a progress note or handoff update.
    Append {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        portable_id: Option<String>,
        #[arg(long)]
        envelope_digest: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        lease_epoch: Option<u64>,
    },
    /// Sync signed session events into the local replica view.
    Sync {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long, default_value_t = 0)]
        after_seq: u64,
    },
    /// Complete the active lease and seal the session.
    Complete {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long, default_value = "continued")]
        outcome: String,
        #[arg(long, default_value = "completed over p2p")]
        summary: String,
        #[arg(long)]
        lease_epoch: Option<u64>,
    },
}

#[derive(Subcommand)]
pub enum LeaseCmd {
    Acquire {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        ttl: Option<u64>,
    },
    Renew {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        ttl: Option<u64>,
        #[arg(long)]
        lease_epoch: Option<u64>,
    },
    Release {
        #[command(flatten)]
        peer: PeerArgs,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        lease_epoch: Option<u64>,
    },
}

#[derive(Args, Clone)]
pub(crate) struct NetArgs {
    /// Bind loopback and disable public relay/discovery.
    #[arg(long)]
    offline: bool,
    /// Optional self-hosted iroh relay URL for online mode.
    #[arg(long)]
    relay_url: Option<String>,
    /// Persistent Ed25519 identity path.
    #[arg(long)]
    identity: Option<PathBuf>,
}

#[derive(Args, Clone)]
pub(crate) struct PeerArgs {
    #[command(flatten)]
    net: NetArgs,
    /// Session ticket printed by `session serve`.
    #[arg(long)]
    ticket: Option<String>,
    /// Read the session ticket from a file.
    #[arg(long)]
    ticket_file: Option<PathBuf>,
    /// Shared coordinator passphrase.
    #[arg(long)]
    passphrase: String,
    #[arg(long, default_value = "cli")]
    agent_label: String,
    #[arg(long, default_value = "cli")]
    session_ref: String,
    /// Print structured JSON instead of pretty text.
    #[arg(long)]
    json: bool,
}

pub fn run(service: &MemoraService, action: P2pCmd, now: i64) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start p2p runtime")?;
    runtime.block_on(run_async(service, action, now))
}

async fn run_async(service: &MemoraService, action: P2pCmd, now: i64) -> Result<()> {
    match action {
        P2pCmd::Serve {
            id,
            ttl,
            offline,
            relay_url,
            ticket_out,
            json,
        } => {
            let exported = service.handoff_export(&id, None, now)?;
            let envelope = exported
                .envelope
                .context("handoff export did not return an envelope")?;
            let handle = serve_handoff(
                envelope,
                memora::handoff::p2p::generate_secret_key(),
                ServeOptions {
                    ttl_secs: ttl,
                    offline,
                    relay_url,
                    ..ServeOptions::default()
                },
            )
            .await?;
            let ticket = handle.ticket.encode()?;
            if let Some(path) = ticket_out.as_deref() {
                write_private_file(path, format!("{ticket}\n").as_bytes())?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ticket": ticket,
                        "portable_id": handle.ticket.portable_id,
                        "diagnostics": handle.diagnostics(offline),
                    }))?
                );
            } else {
                let diagnostics = handle.diagnostics(offline);
                eprintln!(
                    "mode={} relay_urls={:?} ip_addrs={:?}",
                    diagnostics.mode, diagnostics.relay_urls, diagnostics.ip_addrs
                );
                println!("{ticket}");
            }
            wait_for_shutdown().await?;
            handle.shutdown().await
        }
        P2pCmd::Fetch {
            ticket,
            actor,
            session,
            capabilities,
            out,
            resume,
            offline,
            relay_url,
            identity,
        } => {
            let ticket = MemoraHandoffTicket::decode(&ticket)?;
            let capabilities = if capabilities.is_empty() {
                vec!["code".into()]
            } else {
                capabilities
            };
            let identity_path = identity.unwrap_or(default_peer_identity_path()?);
            let secret = load_or_create_secret_key(&identity_path)?;
            let fetched = fetch_handoff_with_options(
                &ticket,
                secret,
                &actor,
                &session,
                &capabilities,
                FetchOptions { offline, relay_url },
            )
            .await?;
            if let Some(path) = out.as_deref() {
                reject_symlink_out(path)?;
                write_envelope_out(path, &fetched.envelope)?;
            }
            if resume {
                let report = resume_after_p2p(
                    Path::new(service.store().project()),
                    &fetched.envelope,
                    None,
                    now,
                )?;
                println!("{}", serde_json::to_string_pretty(&report)?);
                ensure!(
                    !report.blocked,
                    "local workspace is not aligned with the P2P handoff"
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&fetched.envelope)?);
            }
            Ok(())
        }
        P2pCmd::Session { action } => run_session(action).await,
    }
}

async fn run_session(action: SessionCmd) -> Result<()> {
    match action {
        SessionCmd::Demo { offline: _ } => session_demo(true).await,
        SessionCmd::Serve {
            net,
            passphrase,
            ticket_out,
            state_file,
            state_dir,
            session_id,
            agent_label,
            session_ref,
            json,
        } => {
            session_serve(
                net,
                passphrase,
                ticket_out,
                state_file,
                state_dir,
                session_id,
                agent_label,
                session_ref,
                json,
            )
            .await
        }
        SessionCmd::Create { peer, session_id } => {
            let mut client = connect_peer(&peer).await?;
            let author = client.identity(&peer.agent_label, &peer.session_ref)?;
            let event = client
                .request(SessionRequest::Create { session_id, author })
                .await?;
            print_event(&event, peer.json)?;
            client.shutdown().await
        }
        SessionCmd::Status { peer, session_id } => {
            let mut client = connect_peer(&peer).await?;
            client.sync(&session_id, 0).await?;
            let payload = serde_json::json!({
                "session_id": session_id,
                "lease": client.replica.lease,
                "last_seq": client.replica.events.last().map(|event| event.seq),
            });
            print_json_or_pretty(&payload, peer.json)?;
            client.shutdown().await
        }
        SessionCmd::Lease { action } => run_lease(action).await,
        SessionCmd::Append {
            peer,
            session_id,
            note,
            portable_id,
            envelope_digest,
            status,
            lease_epoch,
        } => {
            let mut client = connect_peer(&peer).await?;
            client.sync(&session_id, 0).await?;
            let owner = client.identity(&peer.agent_label, &peer.session_ref)?;
            let epoch = lease_epoch.unwrap_or(client.replica.lease.lease_epoch);
            ensure!(
                note.is_some() || portable_id.is_some(),
                "session append requires --note or --portable-id"
            );
            if let Some(note) = note {
                let event = client
                    .request(SessionRequest::Progress {
                        session_id: session_id.clone(),
                        owner: owner.clone(),
                        lease_epoch: epoch,
                        note,
                    })
                    .await?;
                print_event(&event, peer.json)?;
            }
            if let Some(portable_id) = portable_id {
                let digest =
                    envelope_digest.context("--envelope-digest is required with --portable-id")?;
                let status = status.context("--status is required with --portable-id")?;
                let updated = client
                    .request(SessionRequest::HandoffUpdated {
                        session_id,
                        author: owner,
                        portable_id,
                        envelope_digest: digest,
                        status,
                        lease_epoch: epoch,
                    })
                    .await?;
                print_event(&updated, peer.json)?;
            }
            client.shutdown().await
        }
        SessionCmd::Sync {
            peer,
            session_id,
            after_seq,
        } => {
            let mut client = connect_peer(&peer).await?;
            // Fresh CLI processes start with an empty replica, so catch up from
            // seq 0 before honoring a nonzero --after-seq cursor.
            let events = client.sync(&session_id, 0).await?;
            let events: Vec<_> = events
                .into_iter()
                .filter(|event| event.seq > after_seq)
                .collect();
            print_json_or_pretty(&events, peer.json)?;
            client.shutdown().await
        }
        SessionCmd::Complete {
            peer,
            session_id,
            outcome,
            summary,
            lease_epoch,
        } => {
            let mut client = connect_peer(&peer).await?;
            client.sync(&session_id, 0).await?;
            let owner = client.identity(&peer.agent_label, &peer.session_ref)?;
            let epoch = lease_epoch.unwrap_or(client.replica.lease.lease_epoch);
            let event = client
                .request(SessionRequest::Complete {
                    session_id,
                    owner,
                    lease_epoch: epoch,
                    outcome,
                    result: memora::handoff::HandoffResult {
                        summary,
                        ..Default::default()
                    },
                })
                .await?;
            print_event(&event, peer.json)?;
            client.shutdown().await
        }
    }
}

async fn run_lease(action: LeaseCmd) -> Result<()> {
    match action {
        LeaseCmd::Acquire {
            peer,
            session_id,
            ttl,
        } => {
            let mut client = connect_peer(&peer).await?;
            let owner = client.identity(&peer.agent_label, &peer.session_ref)?;
            let event = client
                .request(SessionRequest::Acquire {
                    session_id,
                    owner,
                    ttl_secs: ttl,
                })
                .await?;
            print_event(&event, peer.json)?;
            client.shutdown().await
        }
        LeaseCmd::Renew {
            peer,
            session_id,
            ttl,
            lease_epoch,
        } => {
            let mut client = connect_peer(&peer).await?;
            client.sync(&session_id, 0).await?;
            let owner = client.identity(&peer.agent_label, &peer.session_ref)?;
            let epoch = lease_epoch.unwrap_or(client.replica.lease.lease_epoch);
            let event = client
                .request(SessionRequest::Renew {
                    session_id,
                    owner,
                    lease_epoch: epoch,
                    ttl_secs: ttl,
                })
                .await?;
            print_event(&event, peer.json)?;
            client.shutdown().await
        }
        LeaseCmd::Release {
            peer,
            session_id,
            lease_epoch,
        } => {
            let mut client = connect_peer(&peer).await?;
            client.sync(&session_id, 0).await?;
            let owner = client.identity(&peer.agent_label, &peer.session_ref)?;
            let epoch = lease_epoch.unwrap_or(client.replica.lease.lease_epoch);
            let event = client
                .request(SessionRequest::Release {
                    session_id,
                    owner,
                    lease_epoch: epoch,
                })
                .await?;
            print_event(&event, peer.json)?;
            client.shutdown().await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn session_serve(
    net: NetArgs,
    passphrase: Option<String>,
    ticket_out: Option<PathBuf>,
    state_file: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    session_id: Option<String>,
    agent_label: String,
    session_ref: String,
    json: bool,
) -> Result<()> {
    if let Some(value) = passphrase.as_deref() {
        validate_passphrase(value)?;
    }
    let identity_path = net
        .identity
        .clone()
        .unwrap_or(default_coordinator_identity_path()?);
    let secret = load_or_create_secret_key(&identity_path)?;
    let state_path = resolve_state_file(state_file.as_deref(), state_dir.as_deref())?;
    let host = serve_session_with_options(
        SessionKey::from_secret(secret),
        SessionServeOptions {
            offline: net.offline,
            relay_url: net.relay_url.clone(),
            passphrase,
            state_file: Some(state_path.clone()),
        },
    )
    .await?;
    if let Some(session_id) = session_id
        && !host.coordinator.has_session(&session_id)
    {
        let author = memora::handoff::p2p::PeerIdentity::new(
            host.coordinator.coordinator_id(),
            agent_label,
            session_ref,
        )?;
        host.coordinator.apply(
            &author.endpoint_id.clone(),
            SessionRequest::Create { session_id, author },
        )?;
        host.persist()?;
    }
    let ticket = host.ticket()?.encode()?;
    if let Some(path) = ticket_out.as_deref() {
        write_private_file(path, format!("{ticket}\n").as_bytes())?;
    }
    let diagnostics = host.diagnostics(net.offline);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ticket": ticket,
                "passphrase": host.passphrase,
                "passphrase_verifier_loaded": host.loaded_existing_verifier && host.passphrase.is_none(),
                "coordinator_id": host.coordinator.coordinator_id(),
                "state_file": state_path,
                "diagnostics": diagnostics,
            }))?
        );
    } else {
        eprintln!(
            "mode={} relay_urls={:?} ip_addrs={:?}",
            diagnostics.mode, diagnostics.relay_urls, diagnostics.ip_addrs
        );
        println!("ticket: {ticket}");
        if let Some(passphrase) = host.passphrase.as_deref() {
            println!("passphrase: {passphrase}");
        } else {
            println!("passphrase: loaded existing verifier; reuse the original passphrase");
        }
        println!("state_file: {}", state_path.display());
    }
    wait_for_shutdown().await?;
    host.shutdown().await
}

async fn connect_peer(peer: &PeerArgs) -> Result<SessionClient> {
    let ticket = load_session_ticket(peer)?;
    let identity_path = peer
        .net
        .identity
        .clone()
        .unwrap_or(default_peer_identity_path()?);
    let secret = load_or_create_secret_key(&identity_path)?;
    SessionClient::connect_with_options(
        SessionKey::from_secret(secret),
        ticket.endpoint_addr.clone(),
        ticket.coordinator_key()?,
        SessionConnectOptions {
            offline: peer.net.offline,
            relay_url: peer.net.relay_url.clone(),
            passphrase: peer.passphrase.clone(),
        },
    )
    .await
}

fn load_session_ticket(peer: &PeerArgs) -> Result<MemoraSessionTicket> {
    match (&peer.ticket, &peer.ticket_file) {
        (Some(_), Some(_)) => anyhow::bail!("pass only one of --ticket or --ticket-file"),
        (Some(ticket), None) => MemoraSessionTicket::decode(ticket),
        (None, Some(path)) => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("read ticket file {}", path.display()))?;
            MemoraSessionTicket::decode(&raw)
        }
        (None, None) => anyhow::bail!("session peer commands require --ticket or --ticket-file"),
    }
}

async fn session_demo(offline: bool) -> Result<()> {
    let coord = SessionKey::generate();
    let host = serve_session_with_offline(coord.clone(), offline).await?;
    let passphrase = host
        .passphrase
        .clone()
        .expect("demo coordinator always knows its passphrase");
    let mut peer_a = SessionClient::connect_with_options(
        SessionKey::generate(),
        host.addr(),
        coord.public(),
        SessionConnectOptions {
            offline,
            relay_url: None,
            passphrase: passphrase.clone(),
        },
    )
    .await?;
    let mut peer_b = SessionClient::connect_with_options(
        SessionKey::generate(),
        host.addr(),
        coord.public(),
        SessionConnectOptions {
            offline,
            relay_url: None,
            passphrase,
        },
    )
    .await?;
    let owner_a = peer_a.identity("codex", "demo-a")?;
    let owner_b = peer_b.identity("codex", "demo-b")?;
    peer_a
        .request(SessionRequest::Create {
            session_id: "sess_cli_demo".into(),
            author: owner_a.clone(),
        })
        .await?;
    let acquired = peer_a
        .request(SessionRequest::Acquire {
            session_id: "sess_cli_demo".into(),
            owner: owner_a,
            ttl_secs: Some(30),
        })
        .await?;
    peer_b.sync("sess_cli_demo", 0).await?;
    let rejected = peer_b
        .request(SessionRequest::Acquire {
            session_id: "sess_cli_demo".into(),
            owner: owner_b,
            ttl_secs: Some(30),
        })
        .await
        .is_err();
    println!(
        "{}",
        serde_json::json!({
            "session_id": "sess_cli_demo",
            "lease_epoch": acquired.kind.lease_epoch(),
            "same_label_rejected": rejected,
            "replica_seq": peer_b.replica.events.last().map(|event| event.seq),
        })
    );
    peer_a.shutdown().await?;
    peer_b.shutdown().await?;
    host.shutdown().await
}

async fn wait_for_shutdown() -> Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .context("listen for SIGTERM")?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("listen for Ctrl-C")?,
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.context("listen for Ctrl-C")?;
    Ok(())
}

fn print_event(event: &memora::handoff::p2p::SessionEvent, json: bool) -> Result<()> {
    print_json_or_pretty(event, json)
}

fn print_json_or_pretty<T: serde::Serialize>(value: &T, _json: bool) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn reject_symlink_out(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            !meta.file_type().is_symlink(),
            "refusing to overwrite a symlink"
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn write_envelope_out(path: &Path, envelope: &memora::handoff::HandoffEnvelope) -> Result<()> {
    reject_symlink_out(path)?;
    memora::handoff::write_envelope_file(path, envelope)
}
