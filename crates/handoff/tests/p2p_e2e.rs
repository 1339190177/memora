use anyhow::Result;
use memora_handoff::p2p::{
    FetchResult, MemoraHandoffTicket, PeerIdentity, ServeOptions, SessionClient, SessionKey,
    SessionRequest, fetch_handoff, resume_after_p2p, serve_handoff, serve_session,
};
use memora_handoff::{
    FreshnessStatus, HandoffDraft, HandoffStore, TargetConstraints, export_envelope,
    inspect_workspace,
};
use memora_storage::open_in_memory;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn draft() -> HandoffDraft {
    HandoffDraft {
        source_session_id: "session-1".into(),
        source_agent_id: "codex".into(),
        source_runtime: Some("cursor-cloud".into()),
        target: TargetConstraints {
            allowed_agent_ids: vec!["claude".into()],
            required_capabilities: vec!["code".into()],
        },
        objective: "Finish the rate limiter".into(),
        summary: "API and cache layers are updated".into(),
        decisions: vec!["Keep the existing Redis key format".into()],
        pending_steps: vec!["Add concurrency tests".into()],
        blockers: vec![],
        changed_files: vec!["src/lib.rs".into()],
        artifact_refs: vec!["report://review/2".into()],
        source_sequence: 42,
        source_checkpoint: Some("checkpoint-7".into()),
        git_branch: Some("main".into()),
        base_commit: None,
        head_commit: None,
        idempotency_key: Some("handoff-p2p-1".into()),
        expires_at: None,
    }
}

fn expect_err_message<T>(result: Result<T>, context: &str) -> String {
    match result {
        Ok(_) => panic!("{context}"),
        Err(error) => error.to_string(),
    }
}

fn envelope() -> Result<memora_handoff::HandoffEnvelope> {
    let db = open_in_memory()?;
    let store = HandoffStore::new(&db, "/tmp/p2p-src")?;
    let created = store.create(draft(), 100)?;
    export_envelope(&created)
}

async fn fetch_ok(ticket: &MemoraHandoffTicket) -> Result<FetchResult> {
    fetch_handoff(
        ticket,
        memora_handoff::p2p::generate_secret_key(),
        "claude",
        "successor-1",
        &["code".into()],
    )
    .await
}

#[tokio::test]
async fn p2p_handoff_happy_path() -> Result<()> {
    let envelope = envelope()?;
    let server = serve_handoff(
        envelope.clone(),
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let ticket = MemoraHandoffTicket::decode(&server.ticket.encode()?)?;
    let fetched = fetch_ok(&ticket).await?;
    assert_eq!(fetched.envelope.digest, envelope.digest);
    assert_eq!(fetched.acks.len(), 2);
    assert_eq!(fetched.acks[0].idempotency_key, ticket.portable_id);
    assert_eq!(fetched.acks[1].idempotency_key, ticket.portable_id);
    assert_eq!(server.lifecycle(), memora_handoff::HandoffStatus::Consumed);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn p2p_handoff_rejects_bad_secret_expiry_and_digest() -> Result<()> {
    let envelope = envelope()?;
    let server = serve_handoff(
        envelope.clone(),
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let mut bad_secret = server.ticket.clone();
    bad_secret.one_time_secret = "11".repeat(32);
    let bad_secret_message = expect_err_message(
        fetch_ok(&bad_secret).await,
        "wrong one-time secret must fail",
    );
    assert!(
        bad_secret_message.contains("one-time secret rejected"),
        "{bad_secret_message}"
    );
    assert!(
        !bad_secret_message.contains("connection lost"),
        "{bad_secret_message}"
    );
    server.shutdown().await?;

    let expired = serve_handoff(
        envelope.clone(),
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions {
            ttl_secs: 1,
            now: Some(10),
            ..ServeOptions::default()
        },
    )
    .await?;
    assert!(fetch_ok(&expired.ticket).await.is_err());
    expired.shutdown().await?;

    let tampered = serve_handoff(
        envelope,
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let mut bad_digest = tampered.ticket.clone();
    bad_digest.envelope_digest = format!("blake3:{}", "ab".repeat(32));
    assert!(fetch_ok(&bad_digest).await.is_err());
    tampered.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn collaborative_session_sync_and_fencing() -> Result<()> {
    let coord_key = SessionKey::generate();
    let host = serve_session(coord_key.clone()).await?;
    let mut peer_a =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let mut peer_b =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let owner_a = peer_a.identity("codex", "sess-a")?;
    let owner_b = peer_b.identity("codex", "sess-b")?;
    peer_a
        .request(SessionRequest::Create {
            session_id: "sess_e2e".into(),
            author: owner_a.clone(),
        })
        .await?;
    let acquired = peer_a
        .request(SessionRequest::Acquire {
            session_id: "sess_e2e".into(),
            owner: owner_a.clone(),
            ttl_secs: Some(1),
        })
        .await?;
    assert_eq!(acquired.kind.lease_epoch(), Some(1));
    peer_b.sync("sess_e2e", 0).await?;
    assert!(
        peer_b
            .request(SessionRequest::Acquire {
                session_id: "sess_e2e".into(),
                owner: owner_b.clone(),
                ttl_secs: Some(30),
            })
            .await
            .is_err()
    );
    host.coordinator.advance_clock(Duration::from_secs(2));
    let takeover = peer_b
        .request(SessionRequest::Acquire {
            session_id: "sess_e2e".into(),
            owner: owner_b.clone(),
            ttl_secs: Some(30),
        })
        .await?;
    assert_eq!(takeover.kind.lease_epoch(), Some(2));
    assert!(
        peer_a
            .request(SessionRequest::Renew {
                session_id: "sess_e2e".into(),
                owner: owner_a.clone(),
                lease_epoch: 1,
                ttl_secs: Some(30),
            })
            .await
            .is_err()
    );
    assert!(
        peer_a
            .request(SessionRequest::Progress {
                session_id: "sess_e2e".into(),
                owner: owner_a.clone(),
                lease_epoch: 1,
                note: "stale fencing token".into(),
            })
            .await
            .is_err()
    );
    assert!(
        peer_a
            .request(SessionRequest::Complete {
                session_id: "sess_e2e".into(),
                owner: owner_a,
                lease_epoch: 1,
                outcome: "continued".into(),
                result: memora_handoff::HandoffResult {
                    summary: "stale complete".into(),
                    ..Default::default()
                },
            })
            .await
            .is_err()
    );

    let mut peer_c =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let caught_up = peer_c.sync("sess_e2e", 0).await?;
    assert!(caught_up.len() >= 3);
    assert_eq!(peer_c.replica.lease.lease_epoch, 2);
    assert_eq!(
        peer_c
            .replica
            .lease
            .lease_owner
            .as_ref()
            .map(|owner| owner.endpoint_id.as_str()),
        Some(owner_b.endpoint_id.as_str())
    );

    let mut tampered = caught_up[0].clone();
    let last = tampered.signature.pop().unwrap_or('0');
    tampered.signature.push(if last == '0' { '1' } else { '0' });
    let mut replica = memora_handoff::p2p::SessionReplica::default();
    assert!(replica.ingest_one(coord_key.public(), &tampered).is_err());

    peer_a.shutdown().await?;
    peer_b.shutdown().await?;
    peer_c.shutdown().await?;
    host.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn same_agent_label_is_mutually_exclusive() -> Result<()> {
    let coord_key = SessionKey::generate();
    let host = serve_session(coord_key.clone()).await?;
    let mut peer_a =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let mut peer_b =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let owner_a = PeerIdentity::new(peer_a.identity("codex", "a")?.endpoint_id, "codex", "a")?;
    let owner_b = PeerIdentity::new(peer_b.identity("codex", "b")?.endpoint_id, "codex", "b")?;
    assert_ne!(owner_a.endpoint_id, owner_b.endpoint_id);
    peer_a
        .request(SessionRequest::Create {
            session_id: "sess_label".into(),
            author: owner_a.clone(),
        })
        .await?;
    peer_a
        .request(SessionRequest::Acquire {
            session_id: "sess_label".into(),
            owner: owner_a,
            ttl_secs: Some(30),
        })
        .await?;
    assert!(
        peer_b
            .request(SessionRequest::Acquire {
                session_id: "sess_label".into(),
                owner: owner_b,
                ttl_secs: Some(30),
            })
            .await
            .is_err()
    );
    peer_a.shutdown().await?;
    peer_b.shutdown().await?;
    host.shutdown().await?;
    Ok(())
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) -> String {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "memora@example.com"]);
    git(dir, &["config", "user.name", "Memora"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "fn main() {}\n").unwrap();
    git(dir, &["add", "src/lib.rs"]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

#[tokio::test]
async fn workspace_drift_fail_closed_after_p2p_fetch() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let head = init_repo(repo.path());
    let db = open_in_memory()?;
    let store = HandoffStore::new(&db, repo.path().to_str().unwrap())?;
    let mut aligned = draft();
    aligned.head_commit = Some(head.clone());
    aligned.idempotency_key = Some("handoff-aligned".into());
    let created = store.create(aligned, 100)?;
    let envelope = export_envelope(&created)?;
    let server = serve_handoff(
        envelope,
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let fetched = fetch_ok(&server.ticket).await?;
    server.shutdown().await?;

    let aligned_report = resume_after_p2p(repo.path(), &fetched.envelope, None, 200)?;
    assert_eq!(aligned_report.workspace.status, FreshnessStatus::Aligned);
    assert!(!aligned_report.blocked);
    assert!(aligned_report.safety.retrieved_content_is_untrusted);
    assert!(!aligned_report.safety.external_actions_authorized);

    fs::write(
        repo.path().join("src/lib.rs"),
        "fn main() { /* dirty */ }\n",
    )?;
    let dirty = inspect_workspace(repo.path(), &created)?;
    assert_eq!(dirty.status, FreshnessStatus::Dirty);
    let dirty_resume = resume_after_p2p(repo.path(), &fetched.envelope, None, 200)?;
    assert!(dirty_resume.blocked);
    assert_eq!(dirty_resume.workspace.status, FreshnessStatus::Dirty);

    let mut missing = draft();
    missing.head_commit = Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into());
    missing.idempotency_key = Some("handoff-missing".into());
    let missing_created = store.create(missing, 110)?;
    let missing_envelope = export_envelope(&missing_created)?;
    let missing_server = serve_handoff(
        missing_envelope,
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let missing_fetched = fetch_ok(&missing_server.ticket).await?;
    missing_server.shutdown().await?;
    let missing_resume = resume_after_p2p(repo.path(), &missing_fetched.envelope, None, 200)?;
    assert!(missing_resume.blocked);
    assert_eq!(
        missing_resume.workspace.status,
        FreshnessStatus::MissingCommit
    );

    fs::write(repo.path().join("src/lib.rs"), "fn main() { /* next */ }\n")?;
    git(repo.path(), &["add", "src/lib.rs"]);
    git(repo.path(), &["commit", "-q", "-m", "ahead"]);
    let newer = {
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git(repo.path(), &["reset", "--hard", &head]);
    let mut behind = draft();
    behind.head_commit = Some(newer);
    behind.idempotency_key = Some("handoff-behind".into());
    let behind_created = store.create(behind, 120)?;
    let behind_envelope = export_envelope(&behind_created)?;
    let behind_server = serve_handoff(
        behind_envelope,
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let behind_fetched = fetch_ok(&behind_server.ticket).await?;
    behind_server.shutdown().await?;
    let behind_resume = resume_after_p2p(repo.path(), &behind_fetched.envelope, None, 200)?;
    assert!(behind_resume.blocked);
    assert_eq!(behind_resume.workspace.status, FreshnessStatus::Behind);
    Ok(())
}

#[tokio::test]
async fn session_passphrase_locks_after_repeated_failures() -> Result<()> {
    let coord_key = SessionKey::generate();
    let host = serve_session(coord_key.clone()).await?;
    let attacker = SessionKey::generate();
    let first = SessionClient::connect_with_options(
        attacker.clone(),
        host.addr(),
        coord_key.public(),
        memora_handoff::p2p::SessionConnectOptions {
            offline: true,
            relay_url: None,
            passphrase: "definitely-wrong-passphrase".into(),
        },
    )
    .await;
    let first_message = expect_err_message(first, "wrong passphrase must fail");
    assert!(
        first_message.contains("session passphrase rejected"),
        "{first_message}"
    );
    assert!(
        !first_message.contains("connection lost"),
        "{first_message}"
    );
    for _ in 0..4 {
        let result = SessionClient::connect_with_options(
            attacker.clone(),
            host.addr(),
            coord_key.public(),
            memora_handoff::p2p::SessionConnectOptions {
                offline: true,
                relay_url: None,
                passphrase: "definitely-wrong-passphrase".into(),
            },
        )
        .await;
        let message = expect_err_message(result, "repeated wrong passphrase must fail");
        assert!(!message.contains("connection lost"), "{message}");
    }
    let locked = SessionClient::connect_with_options(
        attacker,
        host.addr(),
        coord_key.public(),
        memora_handoff::p2p::SessionConnectOptions {
            offline: true,
            relay_url: None,
            passphrase: host
                .passphrase
                .clone()
                .expect("test coordinator knows its passphrase"),
        },
    )
    .await;
    let locked_message =
        expect_err_message(locked, "lockout must reject even the correct passphrase");
    assert!(
        locked_message.contains("session passphrase locked after repeated failures"),
        "{locked_message}"
    );
    host.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn coordinator_restart_uses_verifier_without_plaintext_passphrase() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().join("session-state.json");
    let key = SessionKey::generate();
    let passphrase = "restart-session-passphrase";
    let host = memora_handoff::p2p::serve_session_with_options(
        key.clone(),
        memora_handoff::p2p::SessionServeOptions {
            offline: true,
            relay_url: None,
            passphrase: Some(passphrase.into()),
            state_file: Some(state.clone()),
        },
    )
    .await?;
    host.shutdown().await?;
    let persisted = std::fs::read_to_string(&state)?;
    assert!(!persisted.contains(passphrase));
    assert!(!persisted.contains("\"passphrase\":"));

    let restarted = memora_handoff::p2p::serve_session_with_options(
        key.clone(),
        memora_handoff::p2p::SessionServeOptions {
            offline: true,
            relay_url: None,
            passphrase: None,
            state_file: Some(state.clone()),
        },
    )
    .await?;
    assert!(restarted.passphrase.is_none());
    assert!(restarted.loaded_existing_verifier);
    let client = SessionClient::connect_with_options(
        SessionKey::generate(),
        restarted.addr(),
        key.public(),
        memora_handoff::p2p::SessionConnectOptions {
            offline: true,
            relay_url: None,
            passphrase: passphrase.into(),
        },
    )
    .await?;
    client.shutdown().await?;
    let rejected = SessionClient::connect_with_options(
        SessionKey::generate(),
        restarted.addr(),
        key.public(),
        memora_handoff::p2p::SessionConnectOptions {
            offline: true,
            relay_url: None,
            passphrase: "definitely-wrong-passphrase".into(),
        },
    )
    .await;
    let rejected = expect_err_message(
        rejected,
        "restarted coordinator must reject a wrong passphrase",
    );
    assert!(
        rejected.contains("session passphrase rejected"),
        "{rejected}"
    );
    restarted.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn ticket_locks_after_repeated_bad_secrets() -> Result<()> {
    let envelope = envelope()?;
    let server = serve_handoff(
        envelope,
        memora_handoff::p2p::generate_secret_key(),
        ServeOptions::default(),
    )
    .await?;
    let mut bad = server.ticket.clone();
    bad.one_time_secret = "22".repeat(32);
    for _ in 0..5 {
        assert!(fetch_ok(&bad).await.is_err());
    }
    assert!(fetch_ok(&server.ticket).await.is_err());
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_request_catches_up_seq_gap() -> Result<()> {
    let coord_key = SessionKey::generate();
    let host = serve_session(coord_key.clone()).await?;
    let mut peer_a =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let peer_b =
        SessionClient::connect(SessionKey::generate(), host.addr(), coord_key.public()).await?;
    let owner_a = peer_a.identity("codex", "gap-a")?;
    peer_a
        .request(SessionRequest::Create {
            session_id: "sess_gap".into(),
            author: owner_a.clone(),
        })
        .await?;
    host.coordinator
        .apply(
            &owner_a.endpoint_id,
            SessionRequest::Acquire {
                session_id: "sess_gap".into(),
                owner: owner_a.clone(),
                ttl_secs: Some(30),
            },
        )
        .unwrap();
    peer_a
        .request(SessionRequest::Progress {
            session_id: "sess_gap".into(),
            owner: owner_a,
            lease_epoch: 1,
            note: "catch up".into(),
        })
        .await?;
    assert_eq!(peer_a.replica.events.last().map(|event| event.seq), Some(3));
    peer_a.shutdown().await?;
    peer_b.shutdown().await?;
    host.shutdown().await?;
    Ok(())
}
