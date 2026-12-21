//! Modal dialogs. Copy follows the browser workbench.
use super::format;
use super::theme::{self, Btn, Palette};
use super::{Dialog, Studio, StudioEvent};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};

const ROLES: &[(&str, &str, &str)] = &[
    ("chat", "整理与对话", "支持结构化输出的 GGUF 对话模型"),
    ("embed", "向量检索", "Qwen3-Embedding-0.6B · Q8_0"),
    ("rerank", "结果重排", "BGE-reranker-v2-m3 · Q8_0"),
];

const INTERVALS: &[(i64, &str)] = &[
    (0, "关闭"),
    (1, "1 分钟"),
    (5, "5 分钟"),
    (15, "15 分钟"),
    (60, "每小时"),
];

const CLIENTS: &[&str] = &["codex", "claude", "cursor"];

impl Studio {
    pub(crate) fn dialog_view(
        &mut self,
        dialog: Dialog,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = match &dialog {
            Dialog::Confirm {
                action,
                items,
                kind,
                error,
            } => self.confirm_body(action, items, kind, error, p, cx),
            Dialog::Revise { title, error, .. } => self.revise_body(title, error, p, cx),
            Dialog::Settings { error, endpoints } => {
                self.settings_body(error, *endpoints, p, window, cx)
            }
            Dialog::Connect {
                client,
                info,
                error,
                config_open,
            } => self.connect_body(client, info.as_ref(), error, *config_open, p, cx),
            Dialog::Suggest { .. } => self.suggest_body(p, cx),
        };
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0c17278c))
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .w(px(490.))
                    .max_h(px(640.))
                    .flex()
                    .flex_col()
                    .rounded(px(theme::Radius::PANE))
                    .child(theme::glass_fill(theme::Radius::PANE, true, p.dark))
                    .p(px(24.))
                    .child(
                        div()
                            .id("dialog-body")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .child(body),
                    ),
            )
            .into_any_element()
    }

    fn confirm_body(
        &mut self,
        action: &str,
        items: &[serde_json::Value],
        kind: &str,
        error: &str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let (title, explain) = match action {
            "approve" => (
                "采纳记忆",
                "当前项目的 Agent 将能通过 MCP 读取整条正文。请先确认内容适合共享。",
            ),
            "reject" => (
                "拒绝候选",
                "这条记忆将移至已拒绝，不参与召回。相关摘要可能失效。",
            ),
            "revoke" => ("撤回记忆", "后续召回会排除这条记忆，历史记录将保留。"),
            _ => (
                "提炼记忆",
                "写下适用条件与结论。摘要会保留原始来源，需单独审核。",
            ),
        };
        let count = if items.len() > 1 {
            format!("{title} · {} 条", items.len())
        } else {
            format!(
                "{title} · #{}",
                items
                    .first()
                    .and_then(|item| item["id"].as_i64())
                    .unwrap_or(0)
            )
        };
        let writing = action == "distill";
        let mut body = theme::v(12.)
            .child(theme::heading(count, 22., p))
            .child(div().child(explain.to_string()));
        if writing {
            let mut sources = theme::v(6.);
            for item in items {
                sources = sources.child(theme::muted(
                    format!(
                        "#{} {}",
                        item["id"].as_i64().unwrap_or(0),
                        format::preview(item["content"].as_str().unwrap_or(""), 160)
                    ),
                    p,
                ));
            }
            let mut kinds = theme::h(4.).flex_wrap();
            for (value, label) in [
                ("preference", "用户偏好"),
                ("constraint", "项目约束"),
                ("decision", "技术决策"),
                ("procedural", "操作方法"),
                ("semantic", "知识事实"),
                ("episodic", "会话经历"),
                ("closed_negative", "已否决方案"),
            ] {
                let selected = kind == value;
                let next = value.to_string();
                kinds = kinds.child(
                    theme::chip(format!("summary-{value}"), label, selected, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(Dialog::Confirm { kind, .. }) = &mut this.dialog {
                                *kind = next.clone();
                            }
                            cx.notify();
                        }),
                    ),
                );
            }
            body = body.child(sources).child(kinds).child(
                div()
                    .rounded(px(theme::Radius::ROW))
                    .border_1()
                    .border_color(p.line())
                    .bg(p.surface())
                    .p(px(8.))
                    .child(theme::text_box(&self.draft, 120.)),
            );
        }
        if !error.is_empty() {
            body = body.child(div().text_color(p.danger()).child(error.to_string()));
        }
        let label = if writing { "创建待审摘要" } else { title };
        body.child(self.buttons(label, p, cx))
    }

    fn revise_body(
        &mut self,
        title: &str,
        error: &str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let sources = self
            .dialog
            .as_ref()
            .and_then(|dialog| match dialog {
                Dialog::Revise { id, .. } => self.brief["notes"].as_array().and_then(|notes| {
                    notes
                        .iter()
                        .find(|note| note["memory"]["id"].as_i64() == Some(*id))
                        .and_then(|note| note["sources"].as_array().map(|items| items.len()))
                }),
                _ => None,
            })
            .unwrap_or(0);
        let mut body = theme::v(12.)
            .child(theme::heading(title.to_string(), 22., p))
            .child(div().child(format!(
                "保留 {sources} 条原始出处。采纳后，项目里的 Agent 可以检索到修改后的正文。"
            )))
            .child(
                div()
                    .rounded(px(theme::Radius::ROW))
                    .border_1()
                    .border_color(p.line())
                    .bg(p.surface())
                    .p(px(8.))
                    .child(theme::text_box(&self.draft, 140.)),
            );
        if !error.is_empty() {
            body = body.child(div().text_color(p.danger()).child(error.to_string()));
        }
        body.child(self.buttons("采纳修改", p, cx))
    }

    fn settings_body(
        &mut self,
        error: &str,
        endpoints: bool,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let server = self.weights["server"].as_str().unwrap_or("").to_string();
        let runtime = if server.is_empty() {
            "请选择本机的 llama-server 可执行文件。".into()
        } else {
            server.clone()
        };
        let item = self.weight().cloned();
        let role = self.model_role;
        let mut roles = theme::h(4.).flex_wrap();
        for (value, title, _) in ROLES {
            let selected = role == *value;
            let next = *value;
            roles = roles.child(
                theme::chip(format!("role-{value}"), *title, selected, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.model_role = next;
                        this.refresh_weights("status", serde_json::json!({}), cx);
                    },
                )),
            );
        }
        let blurb = ROLES
            .iter()
            .find(|row| row.0 == role)
            .map(|row| row.2)
            .unwrap_or("");
        let mut controls = theme::v(8.).child(theme::muted(blurb, p));
        if role == "embed" {
            controls = controls.child(theme::muted(
                "由 Memora 启动后，会自动为最近打开的 Git 项目补齐代码向量。外部服务仅供手动使用。",
                p,
            ));
        }
        if let Some(item) = item {
            let online = item["online"].as_str().map(str::to_owned);
            let owned = item["owned"].as_bool().unwrap_or(false);
            let path = item["path"].as_str().unwrap_or("").to_string();
            let port = item["port"].as_u64().unwrap_or(0);
            let startup = item["startup"].as_bool().unwrap_or(false);
            let status = if online.is_some() {
                if owned { "运行中" } else { "外部服务" }
            } else if owned {
                "加载中…"
            } else {
                "未启动"
            };
            controls = controls
                .child(
                    theme::h(8.)
                        .child(theme::heading(format!("127.0.0.1:{port}"), 14., p))
                        .child(theme::badge(
                            if online.is_some() {
                                "active"
                            } else {
                                "pending"
                            },
                            status,
                            p,
                        )),
                )
                .when(online.is_some(), |column| {
                    column.child(theme::heading(online.clone().unwrap_or_default(), 14., p))
                })
                .when(!path.is_empty(), |column| {
                    column.child(theme::muted(path.clone(), p))
                });
            if !path.is_empty() && !server.is_empty() {
                controls = controls.child(
                    theme::chip(
                        "startup",
                        if startup {
                            "随工作台启动"
                        } else {
                            "不随工作台启动"
                        },
                        startup,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refresh_weights(
                            "startup",
                            serde_json::json!({"enabled": !startup}),
                            cx,
                        );
                    })),
                );
            }
            let mut buttons = theme::h(8.).flex_wrap().child(
                theme::button("model-refresh", "重新检测", Btn::Ghost, p).on_click(cx.listener(
                    |this, _, _, cx| this.refresh_weights("status", serde_json::json!({}), cx),
                )),
            );
            if owned {
                buttons = buttons.child(
                    theme::button("stop-model", "停止服务", Btn::Secondary, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.refresh_weights("stop", serde_json::json!({}), cx)
                        }),
                    ),
                );
            } else {
                if !path.is_empty() {
                    buttons = buttons.child(
                        theme::button("forget-model", "移除记录", Btn::Ghost, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.refresh_weights("forget", serde_json::json!({}), cx)
                            }),
                        ),
                    );
                }
                buttons = buttons.child(
                    theme::button("choose-weight", "选择模型", Btn::Secondary, p)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_weight(cx))),
                );
                if online.is_none() {
                    let ready = !server.is_empty() && !path.is_empty();
                    buttons = buttons.child(
                        theme::button("start-model", "启动", Btn::Primary, p)
                            .when(!ready, |button| button.opacity(0.45))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if ready {
                                    this.refresh_weights("start", serde_json::json!({}), cx);
                                }
                            })),
                    );
                }
            }
            controls = controls.child(buttons);
            if let Some(model_error) = item["error"].as_str() {
                controls =
                    controls.child(div().text_color(p.danger()).child(model_error.to_string()));
            }
        }
        let mut body = theme::v(12.)
            .child(
                theme::h(8.)
                    .child(theme::heading("本地模型", 22., p).flex_1())
                    .child(
                        theme::button("close-settings", "关闭", Btn::Ghost, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                this.update_confirm = false;
                                if this.project != 0 && this.page == super::Page::Brief {
                                    this.show_brief(cx);
                                } else {
                                    cx.notify();
                                }
                            }),
                        ),
                    ),
            )
            .child(
                theme::chip("endpoints", "本机模型端口设置", endpoints, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(Dialog::Settings { endpoints, .. }) = &mut this.dialog {
                            *endpoints = !*endpoints;
                        }
                        cx.notify();
                    },
                )),
            );
        if endpoints {
            let report = describe_models(&self.model_status);
            body = body.child(
                theme::v(8.)
                    .child(theme::muted("同一数据库共用设置。仅连接 127.0.0.1，请使用可信的离线服务。自动整理和代码向量只使用 Memora 启动的服务，并绑定这里保存的对话与向量端口。", p))
                    .child(theme::muted("对话与整理端口", p))
                    .child(theme::search_box(&self.chat_port, "filter", p))
                    .child(theme::muted("对话模型 ID", p))
                    .child(theme::search_box(&self.model_id, "book", p))
                    .child(theme::muted("向量端口", p))
                    .child(theme::search_box(&self.embed_port, "filter", p))
                    .child(theme::muted("重排端口", p))
                    .child(theme::search_box(&self.rerank_port, "filter", p))
                    .child(theme::muted("Laya 端口", p))
                    .child(theme::search_box(&self.laya_port, "filter", p))
                    .child(theme::muted("向量服务需提供 Qwen3-Embedding-0.6B-Q8_0。检测仅读取模型目录。", p))
                    .child(theme::muted(if self.checking { "正在检测模型…".into() } else { report }, p))
                    .child(theme::button("save-models", "保存并检测", Btn::Primary, p).on_click(cx.listener(|this, _, window, cx| this.submit_dialog(window, cx)))),
            );
        }
        body = body
            .child(
                theme::h(8.)
                    .child(theme::heading("llama.cpp", 16., p).flex_1())
                    .child(
                        theme::button("runtime", "选择程序", Btn::Secondary, p).on_click(
                            cx.listener(|this, _, window, cx| this.choose_runtime(window, cx)),
                        ),
                    ),
            )
            .child(theme::muted(runtime, p))
            .child(roles)
            .child(controls)
            .child(
                theme::h(6.)
                    .child(theme::icon("lock", p.soft_hex(), 14.))
                    .child(theme::muted(
                        "仅从本机加载权重。请使用可信程序和模型，退出工作台会停止由它启动的服务。",
                        p,
                    )),
            );
        if !error.is_empty() {
            body = body.child(div().text_color(p.danger()).child(error.to_string()));
        }
        let _ = window;
        body.child(self.update_panel(p, cx))
    }

    fn update_panel(&mut self, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let state = self.update_state.clone();
        if state.is_null() {
            return theme::muted("正在读取更新状态…", p);
        }
        if self.update_confirm {
            let version = state["available"].as_str().unwrap_or("");
            let ready = state["ready"].as_bool().unwrap_or(false);
            return theme::v(8.)
                .child(div().child(format!(
                    "{} v{version} 后重启。未保存的编辑和正在进行的任务会中断。",
                    if ready { "安装" } else { "下载并安装" }
                )))
                .child(
                    theme::h(8.)
                        .child(
                            theme::button("later", "取消", Btn::Ghost, p).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.update_confirm = false;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            theme::button("restart-now", "确认更新", Btn::Primary, p).on_click(
                                cx.listener(|_, _, _, cx| cx.emit(StudioEvent::Updates("install"))),
                            ),
                        ),
                );
        }
        let version = state["version"].as_str().unwrap_or("");
        let enabled = state["enabled"].as_bool().unwrap_or(false);
        let busy = state["busy"].as_bool().unwrap_or(false);
        let available = state["available"].as_str().is_some();
        let installed = state["installed"].as_bool().unwrap_or(false);
        let ready = state["ready"].as_bool().unwrap_or(false);
        let message = state["message"].as_str().unwrap_or("").to_string();
        theme::v(8.)
            .child(
                theme::h(8.)
                    .child(theme::heading("桌面应用更新", 16., p).flex_1())
                    .child(theme::muted(format!("v{version}"), p)),
            )
            .child(
                theme::chip(
                    "auto-update",
                    "启动时自动检查并下载 GitHub 正式版",
                    enabled,
                    p,
                )
                .when(busy, |chip| chip.opacity(0.45))
                .on_click(cx.listener(move |_, _, _, cx| {
                    if !busy {
                        cx.emit(StudioEvent::Updates(if enabled {
                            "disable"
                        } else {
                            "enable"
                        }));
                    }
                })),
            )
            .child(div().child(message))
            .child(
                theme::h(8.)
                    .child(
                        theme::button("check-update", "检查更新", Btn::Secondary, p)
                            .when(busy, |button| button.opacity(0.45))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if !busy {
                                    cx.emit(StudioEvent::Updates("check"));
                                }
                            })),
                    )
                    .when(available && installed, |row| {
                        row.child(
                            theme::button(
                                "apply-update",
                                if ready {
                                    "重启安装"
                                } else {
                                    "下载并重启"
                                },
                                Btn::Primary,
                                p,
                            )
                            .when(busy, |button| button.opacity(0.45))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if !busy {
                                        this.update_confirm = true;
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    }),
            )
            .when(available && !installed, |column| {
                column.child(theme::muted("请在安装后的 Memora.app 中更新。", p))
            })
    }

    fn connect_body(
        &mut self,
        client: &str,
        info: Option<&serde_json::Value>,
        error: &str,
        config_open: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let label = self.sync_label();
        let minutes = self.sync["minutes"].as_i64().unwrap_or(0);
        let auto = self.sync["auto"].is_object();
        let organizing = self.sync["organizing"].as_bool().unwrap_or(false);
        let auto_status = if organizing {
            format::organize_progress(&self.sync)
        } else if !auto {
            "开启同步后可选。仅生成待审建议，不自动采纳。".into()
        } else if let Some(failure) = self.sync["auto"]["failure"]
            .as_str()
            .filter(|text| !text.is_empty())
        {
            failure.to_string()
        } else if self.sync["auto"]["dirty"].as_bool().unwrap_or(false) {
            "等待同步完成及由 Memora 启动的对话模型就绪".into()
        } else {
            format!(
                "上次整理 · {}",
                format::when(&self.sync["auto"]["completed"], false)
            )
        };
        let detail = if let Some(message) = self.sync["error"].as_str() {
            message.to_string()
        } else if self.sync["failures"].as_i64().unwrap_or(0) > 0 {
            format!(
                "{} 个来源未能导入，请检查访问权限。",
                self.sync["failures"].as_i64().unwrap_or(0)
            )
        } else if self.sync["checked"].as_i64().is_some() {
            format!(
                "上次导入 {} 条记录，移除 {} 个失效来源。",
                format::comma(self.sync["observations"].as_i64().unwrap_or(0)),
                format::comma(self.sync["withdrawn"].as_i64().unwrap_or(0))
            )
        } else {
            "同步仅读取本项目的规则和本机会话，新增内容需要审核。".into()
        };
        let project = format::project_label(&self.projects, self.project);
        let mut intervals = theme::h(4.).flex_wrap();
        for (value, text) in INTERVALS {
            let selected = minutes == *value;
            let minutes = *value;
            intervals = intervals.child(
                theme::chip(format!("interval-{value}"), *text, selected, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(Dialog::Connect { error, .. }) = &mut this.dialog {
                            error.clear();
                        }
                        this.watch_sync(Some(minutes), cx);
                    },
                )),
            );
        }
        let mut clients = theme::h(4.).flex_wrap();
        for name in CLIENTS {
            let selected = client == *name;
            let next = (*name).to_string();
            clients = clients.child(
                theme::chip(format!("client-{name}"), format::agent(name), selected, p).on_click(
                    cx.listener(move |this, _, _, cx| this.load_client(&next, false, cx)),
                ),
            );
        }
        let mut body = theme::v(12.)
            .child(
                theme::h(8.)
                    .child(theme::heading("同步与接入", 22., p).flex_1())
                    .child(
                        theme::button("close-connect", "关闭", Btn::Ghost, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                theme::h(6.)
                    .child(theme::icon("folder", p.accent_hex(), 14.))
                    .child(theme::muted(project, p)),
            )
            .child(
                theme::h(8.)
                    .child(theme::heading("后台同步", 16., p).flex_1())
                    .child(theme::muted(label, p)),
            )
            .child(intervals)
            .child(div().child(detail))
            .child(theme::muted(
                "开启后立即检查。工作台运行时定期导入，关闭后不再启动新任务。",
                p,
            ))
            .child(
                theme::h(8.)
                    .child(
                        theme::chip("auto-brief", "有变化时自动整理", auto, p)
                            .when(minutes == 0, |chip| chip.opacity(0.45))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.sync["minutes"].as_i64().unwrap_or(0) > 0 {
                                    this.set_auto(!auto, cx);
                                }
                            })),
                    )
                    .child(
                        theme::button("open-models", "管理本地模型", Btn::Ghost, p)
                            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                    ),
            )
            .child(theme::muted(auto_status, p))
            .child(
                theme::h(8.)
                    .child(theme::heading("Agent 接入", 16., p).flex_1())
                    .child(theme::muted("MCP · stdio", p)),
            )
            .child(clients);
        if let Some(info) = info {
            let state = info["state"].as_str().unwrap_or("missing");
            let state_label = match state {
                "matching" => "配置匹配",
                "existing" => "已有配置",
                _ => "未创建",
            };
            let explain = match state {
                "matching" => "重新加载 Agent 并调用 memory.list，随后刷新查看调用时间。",
                "existing" => "已有文件不会被覆盖。请将下方 memora 服务合并到现有配置。",
                _ => "仅在当前项目创建配置。Agent 可读取已采纳的记忆，写入的建议需要人工审核。",
            };
            let file = info["file"].as_str().unwrap_or("").to_string();
            let config = info["config"].as_str().unwrap_or("").to_string();
            let last = info["last_call"].as_i64();
            let client_name = client.to_string();
            body = body
                .child(
                    theme::h(8.)
                        .child(theme::heading(file, 13., p).flex_1().line_clamp(1))
                        .child(theme::muted(state_label, p)),
                )
                .child(div().child(explain.to_string()))
                .child(
                    theme::chip("show-config", "查看配置", config_open, p).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(Dialog::Connect { config_open, .. }) = &mut this.dialog {
                                *config_open = !*config_open;
                            }
                            cx.notify();
                        },
                    )),
                )
                .when(config_open, |column| {
                    column.child(
                        div()
                            .p(px(10.))
                            .rounded(px(12.))
                            .bg(p.surface())
                            .child(config.clone()),
                    )
                })
                .child(theme::muted(
                    "配置含本机绝对路径，请勿提交。仅连接可信的 Agent。",
                    p,
                ))
                .child(
                    theme::h(8.)
                        .child(
                            theme::muted(
                                if let Some(at) = last {
                                    format!(
                                        "最近调用 · {}",
                                        format::when(&serde_json::Value::from(at), false)
                                    )
                                } else {
                                    "尚未收到工具调用".into()
                                },
                                p,
                            )
                            .flex_1(),
                        )
                        .child(
                            theme::button("check-client", "刷新", Btn::Ghost, p).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.load_client(&client_name, false, cx)
                                }),
                            ),
                        ),
                )
                .child(
                    theme::h(8.)
                        .child(
                            theme::button("copy-config", "复制配置", Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, _, cx| this.copy_text(&config, cx)),
                            ),
                        )
                        .when(state == "missing", |row| {
                            let client_name = client.to_string();
                            row.child(
                                theme::button("install-client", "创建项目配置", Btn::Primary, p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.load_client(&client_name, true, cx)
                                    })),
                            )
                        }),
                );
        } else {
            body = body.child(theme::muted("正在检查项目配置…", p));
        }
        if !error.is_empty() {
            body = body.child(div().text_color(p.danger()).child(error.to_string()));
        }
        body
    }

    fn suggest_body(&mut self, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let Some(Dialog::Suggest {
            sources,
            picked,
            targets,
            replace,
            error,
        }) = self.dialog.clone()
        else {
            return div();
        };
        let mut list = theme::v(6.);
        if sources.is_empty() {
            list = list.child(theme::muted("正在读取出处…", p));
        }
        for source in sources {
            let id = source["id"].as_i64().unwrap_or(0);
            let on = picked.contains(&id);
            let content = source["content"].as_str().unwrap_or("").to_string();
            list = list.child(
                div()
                    .id(format!("source-{id}"))
                    .flex()
                    .gap(px(8.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Dialog::Suggest { picked, .. }) = &mut this.dialog {
                            if let Some(index) = picked.iter().position(|item| *item == id) {
                                picked.remove(index);
                            } else {
                                picked.push(id);
                            }
                        }
                        cx.notify();
                    }))
                    .child(theme::check(on, p))
                    .child(div().flex_1().child(format!("#{id} · {content}"))),
            );
        }
        let mut replace_row = theme::h(4.).flex_wrap().child(
            theme::chip("replace-none", "新增建议", replace.is_none(), p).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(Dialog::Suggest { replace, .. }) = &mut this.dialog {
                        *replace = None;
                    }
                    cx.notify();
                },
            )),
        );
        for target in targets {
            let id = target["id"].as_i64().unwrap_or(0);
            let preview = format::preview(target["content"].as_str().unwrap_or(""), 35);
            replace_row = replace_row.child(
                theme::chip(
                    format!("replace-{id}"),
                    format!("替换 #{id} · {preview}"),
                    replace == Some(id),
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Dialog::Suggest { replace, .. }) = &mut this.dialog {
                        *replace = Some(id);
                    }
                    cx.notify();
                })),
            );
        }
        let mut body = theme::v(12.)
            .child(theme::heading("提炼为待审建议", 22., p))
            .child(div().child("编辑为一条规则，再勾选直接支持它的原文。提交后仍需审核。"))
            .child(
                div()
                    .rounded(px(theme::Radius::ROW))
                    .border_1()
                    .border_color(p.line())
                    .bg(p.surface())
                    .p(px(8.))
                    .child(theme::text_box(&self.draft, 120.)),
            )
            .child(list)
            .child(replace_row);
        if !error.is_empty() {
            body = body.child(div().text_color(p.danger()).child(error.to_string()));
        }
        body.child(
            theme::h(8.)
                .justify_end()
                .child(
                    theme::button("discard", "取消", Btn::Ghost, p).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    theme::button("suggest", "提交审核", Btn::Primary, p).on_click(
                        cx.listener(|this, _, window, cx| this.submit_dialog(window, cx)),
                    ),
                ),
        )
    }

    fn buttons(&mut self, confirm: &str, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        theme::h(8.)
            .justify_end()
            .child(
                theme::button("cancel-dialog", "取消", Btn::Ghost, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    },
                )),
            )
            .child(
                theme::button("confirm-dialog", confirm, Btn::Primary, p)
                    .on_click(cx.listener(|this, _, window, cx| this.submit_dialog(window, cx))),
            )
    }

    fn sync_label(&self) -> String {
        let failed = self.sync["error"].as_str().is_some()
            || self.sync["failures"].as_i64().unwrap_or(0) > 0;
        if self.sync["running"].as_bool().unwrap_or(false) {
            "正在导入…".into()
        } else if self.sync["minutes"].as_i64().unwrap_or(0) == 0 {
            "未开启".into()
        } else if failed {
            "同步未完成".into()
        } else if self.sync["checked"].as_i64().is_some() {
            format!("上次同步 · {}", format::when(&self.sync["checked"], false))
        } else {
            "等待首次同步".into()
        }
    }
}

fn describe_models(status: &serde_json::Value) -> String {
    let chat = status["chat"]["model"]
        .as_str()
        .or_else(|| status["chat"]["error"].as_str())
        .unwrap_or("未检测");
    let embedding = status["embedding"]["model"]
        .as_str()
        .or_else(|| status["embedding"]["error"].as_str())
        .unwrap_or("未检测");
    let auth = if status["chat"]["error"].as_str() == Some("需要认证") {
        "\n请在启动时设置 MEMORA_CHAT_KEY_FILE 和 MEMORA_CHAT_KEY_PORT。"
    } else {
        ""
    };
    format!("对话与整理 · {chat}\n向量检索 · {embedding}{auth}")
}
