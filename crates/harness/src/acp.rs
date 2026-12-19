//! ACP Client transport: initialize a session, stream updates, cancel, and deny permissions.
//! A project owns one live ACP session. No filesystem, terminal, or MCP capabilities.
use crate::chat::{LocalHost, Shared};
use agent_client_protocol::{
    self as acp, Agent, Client, ConnectTo, ConnectionTo,
    schema::{ProtocolVersion, v1::*},
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

pub(crate) enum Command {
    Ask(String, Option<Box<dyn Send>>),
    SetMode(SessionModeId),
    SetModel(SessionConfigId, SessionConfigValueId),
    Stop,
}

pub fn denied_permission() -> RequestPermissionOutcome {
    RequestPermissionOutcome::Cancelled
}

pub(crate) fn model_option(options: Vec<SessionConfigOption>) -> Option<SessionConfigOption> {
    options.into_iter().find(|opt| {
        matches!(opt.category, Some(SessionConfigOptionCategory::Model))
            && matches!(opt.kind, SessionConfigKind::Select(_))
    })
}

pub(crate) async fn run(
    agent: impl ConnectTo<Client>,
    cwd: PathBuf,
    state: Shared,
    mut rx: mpsc::UnboundedReceiver<Command>,
) -> acp::Result<()> {
    let updates = state.clone();
    let client = Client.builder();
    let client = client.on_receive_notification(
        async move |n: SessionNotification, _| {
            let mut state = updates.lock().unwrap();
            match n.update {
                SessionUpdate::CurrentModeUpdate(update) => {
                    if let Some(m) = &mut state.modes {
                        m.current_mode_id = update.current_mode_id
                    }
                }
                SessionUpdate::ConfigOptionUpdate(update) => {
                    state.model = model_option(update.config_options)
                }
                event => {
                    if let Some(turn) = state.messages.last_mut() {
                        match event {
                            SessionUpdate::AgentMessageChunk(chunk) => {
                                if let ContentBlock::Text(text) = chunk.content {
                                    turn.answer.push_str(&text.text)
                                }
                            }
                            SessionUpdate::ToolCall(call) => {
                                turn.tools.insert(
                                    call.tool_call_id.0.to_string(),
                                    (call.title, call.status),
                                );
                            }
                            SessionUpdate::ToolCallUpdate(change) => {
                                let item = turn
                                    .tools
                                    .entry(change.tool_call_id.0.to_string())
                                    .or_insert_with(|| ("工具".into(), ToolCallStatus::Pending));
                                if let Some(title) = change.fields.title {
                                    item.0 = title
                                }
                                if let Some(status) = change.fields.status {
                                    item.1 = status
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(())
        },
        agent_client_protocol::on_receive_notification!(),
    );
    let client = client.on_receive_request(
        async |_: RequestPermissionRequest, responder, _| {
            responder.respond(RequestPermissionResponse::new(denied_permission()))
        },
        agent_client_protocol::on_receive_request!(),
    );
    client.connect_with(agent,async move |conn:ConnectionTo<Agent>|{
        let session=tokio::time::timeout(Duration::from_secs(45),async{
            let initialized=conn.send_request(InitializeRequest::new(ProtocolVersion::V1)).block_task().await?;
            let name=initialized.agent_info.map(|info|format!("{} {}",info.name,info.version)).unwrap_or_else(||"ACP v1".into());
            let session=conn.send_request(NewSessionRequest::new(cwd)).block_task().await?;
            let mut s=state.lock().unwrap();
            s.connected=Some(name);
            s.modes=session.modes.clone();
            s.model=model_option(session.config_options.clone().unwrap_or_default());
            Ok::<_,acp::Error>(session)
        }).await.map_err(acp::Error::into_internal_error)??.session_id;
        while let Some(cmd)=rx.recv().await{
            let (prompt, _foreground)=match cmd{
                Command::Ask(prompt, guard)=>(prompt, guard),
                Command::Stop=>continue,
                Command::SetMode(mode)=>{
                    let result=conn.send_request(SetSessionModeRequest::new(session.clone(),mode.clone())).block_task().await;
                    let mut s=state.lock().unwrap();
                    s.configuring=false;
                    if result.is_err(){s.error=Some("Agent 拒绝切换模式")} else if let Some(m)=&mut s.modes{m.current_mode_id=mode}
                    continue
                }
                Command::SetModel(key,value)=>{
                    let result=conn.send_request(SetSessionConfigOptionRequest::new(session.clone(),key,value)).block_task().await;
                    let mut s=state.lock().unwrap();
                    s.configuring=false;
                    match result{
                        Ok(r)=>s.model=model_option(r.config_options),
                        Err(_)=>s.error=Some("Agent 拒绝切换模型")
                    }
                    continue
                }
            };
            let request=conn.send_request(PromptRequest::new(session.clone(),vec![ContentBlock::Text(TextContent::new(prompt))])).block_task();
            tokio::pin!(request);
            let reply=tokio::select!{
                result=&mut request=>result?,
                _=rx.recv()=>{
                    conn.send_notification(CancelNotification::new(session.clone()))?;
                    tokio::time::timeout(Duration::from_secs(5),request).await.map_err(acp::Error::into_internal_error)??
                }
            };
            let mut s=state.lock().unwrap();
            s.running=false;
            s.error=match reply.stop_reason{
                StopReason::EndTurn=>None,
                StopReason::Cancelled=>Some("已停止生成"),
                StopReason::MaxTokens=>Some("已达到输出上限"),
                _=>Some("Agent 提前结束了回答"),
            };
        }
        Ok(())
    }).await
}

pub(crate) fn local_agent(host: Arc<dyn LocalHost>) -> impl ConnectTo<Client> {
    let history = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let agent = Agent.builder();
    let agent = agent.on_receive_request(
        async |_: InitializeRequest, r, _| r.respond(InitializeResponse::new(ProtocolVersion::V1)),
        agent_client_protocol::on_receive_request!(),
    );
    let agent = agent.on_receive_request(
        async |_: NewSessionRequest, r, _| r.respond(NewSessionResponse::new("memora")),
        agent_client_protocol::on_receive_request!(),
    );
    let agent = agent.on_receive_notification(
        async move |_: CancelNotification, _| {
            stop.store(true, Ordering::Relaxed);
            Ok(())
        },
        agent_client_protocol::on_receive_notification!(),
    );
    agent.on_receive_request(async move |req:PromptRequest,r,conn:ConnectionTo<Client>|{
        let Some(ContentBlock::Text(text))=req.prompt.first() else{return Err(acp::Error::invalid_params())};
        let question=text.text.clone();
        let session=req.session_id;
        let history=history.clone();
        let host=host.clone();
        let cancel=cancel.clone();
        cancel.store(false,Ordering::Relaxed);
        conn.clone().spawn(async move {
        let (tx,mut rx)=mpsc::unbounded_channel();
        let worker=tokio::task::spawn_blocking(move||{
            let mut history=history.lock().unwrap();
            host.stream_chat(&mut history, question, &mut |s| tx.send(s).is_ok())
        });
        loop{
            tokio::select!{
                part=rx.recv()=>match part{
                    Some(s)=>conn.send_notification(SessionNotification::new(session.clone(),SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(s))))))?,
                    None=>break,
                },
                _=tokio::time::sleep(Duration::from_millis(60))=>{}
            }
            if cancel.load(Ordering::Relaxed){return r.respond(PromptResponse::new(StopReason::Cancelled))}
        }
        worker.await.map_err(acp::Error::into_internal_error)?.map_err(|_|acp::Error::new(-32603,"local inference failed"))?;
        r.respond(PromptResponse::new(StopReason::EndTurn))
        })
    },agent_client_protocol::on_receive_request!())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_requests_are_cancelled() {
        assert!(matches!(
            denied_permission(),
            RequestPermissionOutcome::Cancelled
        ));
        let response = RequestPermissionResponse::new(denied_permission());
        assert!(matches!(
            response.outcome,
            RequestPermissionOutcome::Cancelled
        ));
    }
}
