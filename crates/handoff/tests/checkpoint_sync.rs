use anyhow::Result;
use memora_handoff::{
    CheckpointChange, CheckpointCommit, CheckpointDraft, CheckpointSlice, CheckpointStore,
    pull_checkpoint, push_checkpoint,
};
use memora_storage::Connection;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

#[test]
fn confirmed_checkpoint_round_trips_and_updates_through_a_bare_remote() -> Result<()> {
    let bare = tempfile::tempdir()?;
    let sender = tempfile::tempdir()?;
    let receiver = tempfile::tempdir()?;
    git(bare.path(), &["init", "--bare", "-q"]);
    for workspace in [&sender, &receiver] {
        git(workspace.path(), &["init", "-q"]);
        git(
            workspace.path(),
            &["remote", "add", "shared", bare.path().to_str().unwrap()],
        );
    }
    let dirty_path = sender.path().join("local.txt");
    std::fs::write(&dirty_path, "only this checkout")?;
    let sender_db = Connection::open_in_memory()?;
    let receiver_db = Connection::open_in_memory()?;
    let sender_store = CheckpointStore::new(&sender_db, sender.path().to_str().unwrap())?;
    let receiver_store = CheckpointStore::new(&receiver_db, receiver.path().to_str().unwrap())?;
    let approved_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let proposed_sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let link = |sha: &str| CheckpointCommit {
        commit_sha: sha.into(),
        repo: None,
        confidence: "explicit".into(),
        confidence_reason: None,
        trailer_key: None,
        review_status: "proposed".into(),
    };
    let created = sender_store.create(
        CheckpointDraft {
            intent: "Implement retry".into(),
            cwd: Some(sender.path().display().to_string()),
            slices: vec![CheckpointSlice {
                session_id: "session-1".into(),
                agent: Some("codex".into()),
                turn_id: None,
                turn_index: None,
                prompt_text: Some("private research notes".into()),
                started_at: None,
                ended_at: None,
                evidence_path: Some("/home/dev/transcript.jsonl".into()),
                evidence_position: None,
                evidence_hash: None,
                cwd: None,
            }],
            changes: vec![CheckpointChange {
                path: "src/retry.rs".into(),
                hunk_digest: None,
                blob_digest: None,
                symbol_name: Some("retry".into()),
                stable_id: None,
                change_kind: Some("added".into()),
            }],
            commits: vec![link(approved_sha), link(proposed_sha)],
            ..Default::default()
        },
        "local",
        10,
    )?;
    let id = &created.checkpoint.id;
    assert!(push_checkpoint(&sender_store, sender.path(), "shared", id).is_err());
    sender_store.review(id, true, "local", 11)?;
    sender_db.execute(
        "UPDATE work_checkpoint_commit SET review_status='rejected' WHERE checkpoint_id=? AND commit_sha=?",
        (id, proposed_sha),
    )?;
    assert!(
        push_checkpoint(
            &sender_store,
            sender.path(),
            bare.path().to_str().unwrap(),
            id
        )
        .is_err()
    );

    let first = push_checkpoint(&sender_store, sender.path(), "shared", id)?;
    assert!(first.published);
    assert_eq!(
        git(bare.path(), &["for-each-ref", "--format=%(refname)"]),
        first.reference
    );
    assert!(git(sender.path(), &["for-each-ref"]).is_empty());
    let packet = git(
        bare.path(),
        &["show", &format!("{}:checkpoint.json", first.revision)],
    );
    for private in [
        "private research notes",
        "/home/dev",
        sender.path().to_str().unwrap(),
        proposed_sha,
    ] {
        assert!(
            !packet.contains(private),
            "{private} leaked into published evidence"
        );
    }
    let repeated = push_checkpoint(&sender_store, sender.path(), "shared", id)?;
    assert!(!repeated.published);
    assert_eq!(repeated.revision, first.revision);

    let pulled = pull_checkpoint(&receiver_store, receiver.path(), "shared", id, "local", 20)?;
    assert!(pulled.imported);
    assert_eq!(pulled.id, *id);
    let view = receiver_store.show(&pulled.id)?;
    assert_eq!(view.checkpoint.review_status, "proposed");
    assert_eq!(view.slices[0].session_id, "session-1");
    assert_eq!(view.changes[0].symbol_name.as_deref(), Some("retry"));
    assert_eq!(view.commits[0].review_status, "proposed");
    assert_eq!(receiver_store.for_commit(approved_sha)?.len(), 1);
    receiver_store.review(id, true, "local", 21)?;
    assert!(
        !pull_checkpoint(&receiver_store, receiver.path(), "shared", id, "local", 22)?.imported
    );
    assert_eq!(
        receiver_store.show(id)?.checkpoint.review_status,
        "confirmed"
    );
    assert!(push_checkpoint(&receiver_store, receiver.path(), "shared", id).is_err());

    sender_store.record(
        id,
        CheckpointDraft {
            intent: "Implement bounded retry".into(),
            commits: vec![link("cccccccccccccccccccccccccccccccccccccccc")],
            ..Default::default()
        },
        "local",
        13,
    )?;
    sender_store.review(id, true, "local", 14)?;
    let updated = push_checkpoint(&sender_store, sender.path(), "shared", id)?;
    assert!(updated.published);
    assert_eq!(
        git(
            bare.path(),
            &["rev-parse", &format!("{}^", updated.revision)]
        ),
        first.revision
    );
    assert!(pull_checkpoint(&receiver_store, receiver.path(), "shared", id, "local", 23)?.imported);
    let view = receiver_store.show(id)?;
    assert_eq!(view.checkpoint.intent, "Implement bounded retry");
    assert_eq!(view.checkpoint.review_status, "proposed");
    assert_eq!(view.commits.len(), 2);
    assert!(git(receiver.path(), &["for-each-ref"]).is_empty());
    assert_eq!(std::fs::read_to_string(dirty_path)?, "only this checkout");

    git(
        bare.path(),
        &["update-ref", &first.reference, &first.revision],
    );
    let error =
        pull_checkpoint(&receiver_store, receiver.path(), "shared", id, "local", 24).unwrap_err();
    assert!(error.to_string().contains("diverged"));
    Ok(())
}
