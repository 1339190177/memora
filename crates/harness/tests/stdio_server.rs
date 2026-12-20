//! Exercise the harness ACP server over real stdio pipes with the harness client.
use memora_harness::StdioClient;
use std::path::PathBuf;

fn stub_command() -> String {
    let bin = env!("CARGO_BIN_EXE_memora-harness-acp-stub");
    StdioClient::command_line(PathBuf::from(bin), &[] as &[&str])
}

#[test]
fn stdio_server_initialize_prompt_cancel_and_shutdown() {
    let client = StdioClient::spawn(stub_command()).expect("spawn stub ACP server");
    assert!(
        client
            .agent_name()
            .is_some_and(|name| name.starts_with("memora ")),
        "{:?}",
        client.agent_name()
    );
    let session = client
        .new_session(std::env::current_dir().unwrap())
        .expect("session/new");
    let reply = client.prompt(&session, "hello").expect("session/prompt");
    assert_eq!(reply.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(reply.answer, "echo:hello");
    assert!(
        reply.updates.len() >= 2,
        "expected streamed message chunks, got {:?}",
        reply.updates
    );
    assert!(
        reply
            .thoughts
            .iter()
            .any(|thought| thought.contains("Recalled project")),
        "{:?}",
        reply.thoughts
    );

    let cancelled = client
        .prompt_and_cancel(&session, "hold")
        .expect("session/cancel");
    assert_eq!(cancelled.stop_reason.as_deref(), Some("cancelled"));
    client.shutdown().expect("clean EOF shutdown");
}
