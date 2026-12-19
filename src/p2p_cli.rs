use anyhow::{Context as _, Result, ensure};
use clap::Subcommand;
use memora::MemoraService;
use memora::handoff::p2p::{
    MemoraHandoffTicket, ServeOptions, SessionClient, SessionKey, SessionRequest, fetch_handoff,
    resume_after_p2p, serve_handoff, serve_session,
};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum P2pCmd {
    /// Serve a handoff envelope over iroh and print a one-shot ticket.
    Serve {
        id: String,
        #[arg(long, default_value_t = 600)]
        ttl: i64,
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
    },
    /// Collaborative session demo commands against a local coordinator.
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
}

#[derive(Subcommand)]
pub enum SessionCmd {
    /// Run an in-process coordinator + two-peer lease demo on loopback.
    Demo,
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
        P2pCmd::Serve { id, ttl } => {
            let exported = service.handoff_export(&id, None, now)?;
            let envelope = exported
                .envelope
                .context("handoff export did not return an envelope")?;
            let handle = serve_handoff(
                envelope,
                memora::handoff::p2p::generate_secret_key(),
                ServeOptions {
                    ttl_secs: ttl,
                    ..ServeOptions::default()
                },
            )
            .await?;
            println!("{}", handle.ticket.encode()?);
            tokio::signal::ctrl_c().await?;
            handle.shutdown().await
        }
        P2pCmd::Fetch {
            ticket,
            actor,
            session,
            capabilities,
            out,
            resume,
        } => {
            let ticket = MemoraHandoffTicket::decode(&ticket)?;
            let capabilities = if capabilities.is_empty() {
                vec!["code".into()]
            } else {
                capabilities
            };
            let fetched = fetch_handoff(
                &ticket,
                memora::handoff::p2p::generate_secret_key(),
                &actor,
                &session,
                &capabilities,
            )
            .await?;
            if let Some(path) = out.as_deref() {
                write_envelope_out(path, &fetched.envelope)?;
            }
            if resume {
                let report = resume_after_p2p(Path::new("."), &fetched.envelope, None, now)?;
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
        P2pCmd::Session {
            action: SessionCmd::Demo,
        } => session_demo().await,
    }
}

async fn session_demo() -> Result<()> {
    let coord = SessionKey::generate();
    let host = serve_session(coord.clone()).await?;
    let mut peer_a =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord.public()).await?;
    let mut peer_b =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord.public()).await?;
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

fn write_envelope_out(path: &Path, envelope: &memora::handoff::HandoffEnvelope) -> Result<()> {
    if path.exists() {
        let meta = std::fs::symlink_metadata(path)?;
        ensure!(
            !meta.file_type().is_symlink(),
            "refusing to overwrite a symlink"
        );
    }
    memora::handoff::write_envelope_file(path, envelope)
}
