use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn memora_bin() -> Option<PathBuf> {
    option_env!("CARGO_BIN_EXE_memora").map(PathBuf::from)
}

fn run(bin: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin)
        .env("HOME", home)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn p2p_help_exposes_online_defaults_and_session_commands() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let serve = run(&bin, home.path(), &["handoff", "p2p", "serve", "--help"]);
    let serve_help = String::from_utf8_lossy(&serve.stdout);
    assert!(serve.status.success(), "{serve_help}");
    assert!(serve_help.contains("--offline"));
    assert!(serve_help.contains("--relay-url"));
    assert!(!serve_help.contains("--offline[=<OFFLINE>]"));

    let session = run(&bin, home.path(), &["handoff", "p2p", "session", "--help"]);
    let session_help = String::from_utf8_lossy(&session.stdout);
    assert!(session.status.success(), "{session_help}");
    for command in [
        "demo", "serve", "create", "status", "lease", "append", "sync", "complete",
    ] {
        assert!(
            session_help.contains(command),
            "missing {command} in {session_help}"
        );
    }
}

#[test]
fn session_demo_runs_offline() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let output = run(
        &bin,
        home.path(),
        &["handoff", "p2p", "session", "demo", "--offline"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("sess_cli_demo"));
}

#[test]
fn session_serve_and_peer_commands_work_offline() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let ticket_path = home.path().join("session.ticket");
    let state_path = home.path().join("session-state.json");
    let identity = home.path().join("coordinator.key");
    let peer_identity = home.path().join("peer.key");
    let mut child = Command::new(&bin)
        .env("HOME", home.path())
        .args([
            "handoff",
            "p2p",
            "session",
            "serve",
            "--offline",
            "--json",
            "--passphrase",
            "cli-session-passphrase",
            "--ticket-out",
            ticket_path.to_str().unwrap(),
            "--state-file",
            state_path.to_str().unwrap(),
            "--identity",
            identity.to_str().unwrap(),
            "--session-id",
            "sess_cli_live",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_file(&ticket_path, Duration::from_secs(10));
    let ticket = fs::read_to_string(&ticket_path).unwrap();
    let peer = |args: &[&str]| {
        let mut command = vec!["handoff", "p2p", "session"];
        command.extend_from_slice(args);
        command.extend([
            "--offline",
            "--ticket-file",
            ticket_path.to_str().unwrap(),
            "--passphrase",
            "cli-session-passphrase",
            "--identity",
            peer_identity.to_str().unwrap(),
            "--json",
        ]);
        run(&bin, home.path(), &command)
    };

    let acquired = peer(&[
        "lease",
        "acquire",
        "--session-id",
        "sess_cli_live",
        "--ttl",
        "30",
    ]);
    assert!(
        acquired.status.success(),
        "{}",
        String::from_utf8_lossy(&acquired.stderr)
    );
    let appended = peer(&[
        "append",
        "--session-id",
        "sess_cli_live",
        "--note",
        "cross-machine ready",
    ]);
    assert!(
        appended.status.success(),
        "{}",
        String::from_utf8_lossy(&appended.stderr)
    );
    let status = peer(&["status", "--session-id", "sess_cli_live"]);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let synced = peer(&["sync", "--session-id", "sess_cli_live"]);
    assert!(
        synced.status.success(),
        "{}",
        String::from_utf8_lossy(&synced.stderr)
    );
    let delta = peer(&["sync", "--session-id", "sess_cli_live", "--after-seq", "1"]);
    assert!(
        delta.status.success(),
        "{}",
        String::from_utf8_lossy(&delta.stderr)
    );
    let delta_events: serde_json::Value = serde_json::from_slice(&delta.stdout).unwrap();
    assert!(
        delta_events
            .as_array()
            .unwrap()
            .iter()
            .all(|event| { event["seq"].as_u64().unwrap() > 1 })
    );
    let completed = peer(&["complete", "--session-id", "sess_cli_live"]);
    assert!(
        completed.status.success(),
        "{}",
        String::from_utf8_lossy(&completed.stderr)
    );
    assert!(state_path.exists());
    let persisted = fs::read_to_string(&state_path).unwrap();
    assert!(!persisted.contains("cli-session-passphrase"));
    assert!(!persisted.contains("\"passphrase\":"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ticket_mode = fs::metadata(&ticket_path).unwrap().permissions().mode() & 0o777;
        let state_mode = fs::metadata(&state_path).unwrap().permissions().mode() & 0o777;
        let identity_mode = fs::metadata(&identity).unwrap().permissions().mode() & 0o777;
        assert_eq!(ticket_mode, 0o600);
        assert_eq!(state_mode, 0o600);
        assert_eq!(identity_mode, 0o600);
    }
    let _ = ticket;
    stop_child(&mut child);

    let restarted_ticket = home.path().join("session-restart.ticket");
    let mut restarted = Command::new(&bin)
        .env("HOME", home.path())
        .args([
            "handoff",
            "p2p",
            "session",
            "serve",
            "--offline",
            "--json",
            "--passphrase",
            "cli-session-passphrase",
            "--ticket-out",
            restarted_ticket.to_str().unwrap(),
            "--state-file",
            state_path.to_str().unwrap(),
            "--identity",
            identity.to_str().unwrap(),
            "--session-id",
            "sess_cli_live",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_file(&restarted_ticket, Duration::from_secs(10));
    stop_child(&mut restarted);
}

fn wait_for_file(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists()
            && fs::metadata(path)
                .map(|meta| meta.len() > 0)
                .unwrap_or(false)
        {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {}", path.display());
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
    if let Some(stdout) = child.stdout.take() {
        let _ = BufReader::new(stdout).lines().count();
    }
}
