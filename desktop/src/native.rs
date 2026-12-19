//! Adapt Pero's typed panel intents to Memora's project-bound ACP sessions.
use gpui_kit::{
    component::{
        IconName, Selectable, Sizable,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    prelude::*,
    *,
};
use memora_runtime::native::{Request, Scope, Session, Update, agents};
use pero_chat_ui::{AgentChoice, ChatAction, ChatPanel, theme};
use pero_contracts::{HostCommand, HostEvent};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::mpsc};

pub fn appearance(dark: bool, cx: &mut App) {
    let palettes: theme::Palettes =
        serde_json::from_str(include_str!(env!("PERO_THEME"))).expect("Pero palettes");
    theme::UiAppearance::resolve(&Default::default(), dark, &palettes).install(cx);
}
pub enum Navigation {
    Inspect(i64),
    Close,
    Folder,
    Propose(Value),
}
impl EventEmitter<Navigation> for Dock {}
struct Thread {
    tx: mpsc::Sender<Request>,
    sources: Vec<i64>,
    agent: Option<String>,
    answer: String,
    finished: bool,
}
pub struct Dock {
    panel: Entity<ChatPanel>,
    db: PathBuf,
    project: i64,
    threads: HashMap<String, Thread>,
    reference: Option<i64>,
    scope: Scope,
    _subscription: Subscription,
}
impl Dock {
    pub fn new(
        db: PathBuf,
        project: i64,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel = cx.new(|cx| ChatPanel::new("zh-CN".into(), window, cx));
        let sub = cx.subscribe(&panel, |this, _, a: &ChatAction, cx| match a {
            ChatAction::Command(cmd) => this.handle(cmd, cx),
            ChatAction::ChooseWorkspace => cx.emit(Navigation::Folder),
            ChatAction::Selected { .. } => {
                this.reference = None;
                cx.notify()
            }
            ChatAction::ChooseContext { .. } => this.panel.update(cx, |panel, cx| {
                panel.error = Some("请从资料库选择「追问」来引用记忆".into());
                cx.notify()
            }),
            _ => {}
        });
        panel.update(cx, |p, cx| {
            p.set_conversation_page(true);
            p.agents = agents()
                .into_iter()
                .map(|(id, name)| AgentChoice {
                    id,
                    name,
                    available: true,
                })
                .collect();
            p.workspace = if project == 0 {
                "全局记忆".into()
            } else {
                label.into()
            };
            p.receive(&HostEvent::new("ready", None, String::new()), cx);
            let mut replay = HostEvent::new("replay", None, String::new());
            replay.data = json!({"events":[],"active":[]});
            p.receive(&replay, cx);
        });
        Self {
            panel,
            db,
            project,
            threads: HashMap::new(),
            reference: None,
            scope: if project == 0 {
                Scope::Off
            } else {
                Scope::Recall
            },
            _subscription: sub,
        }
    }
    pub fn attach(&mut self, id: i64, cx: &mut Context<Self>) {
        self.reference = Some(id);
        cx.notify()
    }
    fn emit(&self, id: &str, kind: &str, text: String, data: Value, cx: &mut Context<Self>) {
        let mut event = HostEvent::new(kind, None, text);
        event.thread_id = Some(id.into());
        event.data = data;
        self.panel.update(cx, |p, cx| {
            p.receive(&event, cx);
            cx.notify();
        });
    }
    fn handle(&mut self, cmd: &HostCommand, cx: &mut Context<Self>) {
        match cmd {
            HostCommand::NewSession {
                thread_id: id,
                agent_id,
                ..
            } => {
                let Ok(mut session) = Session::open(agent_id) else {
                    self.emit(
                        id,
                        "session_error",
                        "只支持已发现的本机 Agent".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                };
                let (tx, rx) = mpsc::channel();
                let (send, receive) = async_channel::unbounded();
                let db = self.db.clone();
                let project = self.project;
                std::thread::spawn(move || {
                    session.serve(&db, project, rx, |result| {
                        let _ = send.try_send(result);
                    })
                });
                self.threads.insert(
                    id.clone(),
                    Thread {
                        tx,
                        sources: vec![],
                        agent: None,
                        answer: String::new(),
                        finished: false,
                    },
                );
                let workspace = self.panel.read(cx).workspace.clone();
                self.emit(
                    id,
                    "session_created",
                    String::new(),
                    json!({"workspace":workspace,"agent":agent_id}),
                    cx,
                );
                self.emit(
                    id,
                    "session_ready",
                    String::new(),
                    json!({"sessionId":id}),
                    cx,
                );
                let id = id.clone();
                cx.spawn(async move |this, cx| {
                    while let Ok(event) = receive.recv().await {
                        let updated = this.update(cx, |this, cx| {
                            let Some(thread) = this.threads.get_mut(&id) else {
                                return;
                            };
                            match event {
                                Ok(Some(Update::Sources(ids))) => thread.sources = ids,
                                Ok(Some(Update::Connected(name))) => thread.agent = Some(name),
                                Ok(Some(Update::Delta(delta))) => {
                                    thread.answer.push_str(&delta);
                                    let chunk = json!({
                                        "sessionUpdate":"agent_message_chunk",
                                        "content":{"type":"text","text":delta}
                                    });
                                    this.emit(&id, "session_update", String::new(), chunk, cx)
                                }
                                Ok(None) => {
                                    thread.finished = true;
                                    this.emit(
                                        &id,
                                        "turn_finished",
                                        String::new(),
                                        json!({"stopReason":"end_turn"}),
                                        cx,
                                    )
                                }
                                Err(e) => {
                                    thread.agent = None;
                                    this.emit(&id, "session_error", e.to_string(), Value::Null, cx)
                                }
                            }
                            cx.notify();
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
            }
            HostCommand::Prompt {
                thread_id: id,
                text,
                contexts,
            } => {
                if !contexts.is_empty() {
                    self.emit(
                        id,
                        "session_error",
                        "此面板仅允许引用 Memora 中的记忆。".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                }
                let Some(t) = self.threads.get_mut(id) else {
                    return;
                };
                t.finished = false;
                t.sources.clear();
                t.answer.clear();
                if t.tx
                    .send(Request::Ask {
                        question: text.clone(),
                        reference: self.reference.take(),
                        scope: self.scope,
                    })
                    .is_err()
                {
                    self.emit(
                        id,
                        "session_error",
                        "会话已关闭，请新建对话".into(),
                        Value::Null,
                        cx,
                    );
                    return;
                }
                self.emit(id, "user_message", text.clone(), Value::Null, cx);
                self.emit(id, "turn_started", String::new(), Value::Null, cx);
            }
            HostCommand::Cancel { thread_id } => {
                if let Some(t) = self.threads.get(thread_id) {
                    let _ = t.tx.send(Request::Stop);
                }
            }
            HostCommand::Close { thread_id } | HostCommand::Delete { thread_id } => {
                self.threads.remove(thread_id);
                self.emit(
                    thread_id,
                    if matches!(cmd, HostCommand::Close { .. }) {
                        "session_closed"
                    } else {
                        "session_deleted"
                    },
                    String::new(),
                    Value::Null,
                    cx,
                )
            }
            _ => {}
        }
        cx.notify()
    }
}
impl Render for Dock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.panel.read(cx);
        let current = p.active_chat.unwrap_or_default();
        let count = p.chats.len();
        let t = p.chats.get(current).and_then(|c| self.threads.get(&c.id));
        let label = t
            .and_then(|t| t.agent.clone())
            .unwrap_or_else(|| "本机对话".into());
        let palette = theme::UiAppearance::global(cx).palette.clone();
        let choices = if self.project == 0 {
            vec![(Scope::Off, "不附加"), (Scope::Personal, "个人收藏")]
        } else {
            vec![
                (Scope::Recall, "项目记忆"),
                (Scope::Conflicts, "待确认"),
                (Scope::Timeline, "时间线"),
                (Scope::Off, "不附加"),
            ]
        };
        let mut bar = h_flex().w_full().p_2().gap_1().child(
            div()
                .flex_1()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        );
        if count > 1 {
            for (i, icon) in [(0, IconName::ChevronLeft), (1, IconName::ChevronRight)] {
                let index = if i == 0 {
                    (current + count - 1) % count
                } else {
                    (current + 1) % count
                };
                bar = bar.child(
                    Button::new(("thread", i as usize))
                        .ghost()
                        .small()
                        .icon(icon)
                        .tooltip(format!("对话 {}/{}", index + 1, count))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.panel.update(cx, |p, cx| p.focus_chat(Some(index), cx))
                        })),
                );
            }
        }
        bar = bar
            .child(
                Button::new("new")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip("新对话")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.panel.update(cx, |p, cx| p.new_chat(cx))),
                    ),
            )
            .child(
                Button::new("close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("收起")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigation::Close))),
            );
        let mut scope = h_flex().px_2().gap_1().pb_2().flex_wrap();
        if let Some(id) = self.reference {
            scope = scope.child(
                Button::new("reference")
                    .small()
                    .label(format!("引用 #{id}  ×"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reference = None;
                        cx.notify()
                    })),
            )
        } else {
            for (index, (key, name)) in choices.into_iter().enumerate() {
                scope = scope.child(
                    Button::new(("scope", index))
                        .small()
                        .ghost()
                        .selected(self.scope == key)
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.scope = key;
                            cx.notify()
                        })),
                )
            }
        }
        let mut view = v_flex()
            .size_full()
            .min_h_0()
            .bg(palette.surface)
            .text_color(palette.text)
            .child(bar)
            .child(scope);
        if let Some(t) = t.filter(|t| !t.sources.is_empty() && self.project != 0) {
            let mut refs = h_flex().px_2().pb_1().flex_wrap().gap_1();
            for &id in &t.sources {
                refs = refs.child(
                    Button::new(("cite", id as usize))
                        .small()
                        .ghost()
                        .label(format!("#{id}"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Navigation::Inspect(id)))),
                );
            }
            if t.finished && !t.answer.is_empty() {
                let value = json!({"citations":t.sources,"answer":t.answer});
                refs = refs.child(
                    Button::new("suggest")
                        .small()
                        .ghost()
                        .label("提炼建议")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(Navigation::Propose(value.clone()))
                        })),
                );
            }
            view = view.child(refs)
        }
        view.child(div().flex_1().min_h_0().w_full().child(self.panel.clone()))
    }
}
