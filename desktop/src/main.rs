mod native;
mod update;
use anyhow::Result;
use clap::Parser;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        IconName, Selectable, Sizable, TitleBar,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    *,
};
use gpui_webview::WebView;
use memora::web::Workbench;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(long)]
    project: Option<PathBuf>,
    #[arg(long)]
    home: Option<PathBuf>,
    #[arg(long)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Mode>,
}

#[derive(clap::Subcommand)]
enum Mode {
    /// Serve the selected project over stdio without opening a window.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
    },
}

struct Desktop {
    page: Entity<WebView>,
    tab: usize,
    scope: i64,
    project_label: String,
    dark: bool,
    dock_open: bool,
    dock: Option<Entity<native::Dock>>,
    db: PathBuf,
    logo: std::sync::Arc<Image>,
    url: String,
}

impl Desktop {
    fn set_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = cx.new(|cx| {
            native::Dock::new(self.db.clone(), self.scope, &self.project_label, window, cx)
        });
        cx.subscribe(
            &dock,
            |this, _, action: &native::Navigation, cx| match action {
                native::Navigation::Close => {
                    this.dock_open = false;
                    cx.notify()
                }
                native::Navigation::Inspect(id) => {
                    this.script(&format!("inspectMemory({id}).catch(showError)"), cx)
                }
                native::Navigation::Folder => this.script("pickFolder()", cx),
                native::Navigation::Propose(value) => {
                    this.script(&format!("draftRule({value}).catch(showError)"), cx)
                }
            },
        )
        .detach();
        self.dock = Some(dock);
    }
    fn script(&self, js: &str, cx: &App) {
        let _ = self.page.read(cx).raw().evaluate_script(js);
    }
}

impl Render for Desktop {
    fn render(&mut self, win: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let url = format!("{}@{}", self.url, self.scope);
        let global = self.scope == 0;
        let tabs = ["项目记忆", "资料库", "上下文"]
            .into_iter()
            .enumerate()
            .map(|(index, label)| {
                Button::new(("tab", index))
                    .ghost()
                    .rounded(px(18.))
                    .selected(index == self.tab)
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.script(
                            [
                                "showBrief()",
                                "document.getElementById('reviewTab').click()",
                                "switchPage(true)",
                            ][index],
                            cx,
                        );
                    }))
            });
        let tools = h_flex()
            .gap_1()
            .justify_end()
            .flex_1()
            .child(
                Button::new("open-folder")
                    .small()
                    .ghost()
                    .rounded(px(16.))
                    .icon(IconName::Folder)
                    .label("打开文件夹")
                    .tooltip("打开文件夹  ⌘O")
                    .on_click(cx.listener(|this, _, _, cx| this.script("pickFolder()", cx))),
            )
            .child(
                Button::new("dock")
                    .small()
                    .ghost()
                    .rounded(px(16.))
                    .selected(self.dock_open)
                    .icon(if self.dock_open {
                        IconName::PanelRightClose
                    } else {
                        IconName::PanelRightOpen
                    })
                    .tooltip("对话侧栏")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dock_open = !this.dock_open;
                        cx.notify()
                    })),
            )
            .child(
                Button::new("settings")
                    .small()
                    .ghost()
                    .rounded(px(18.))
                    .icon(IconName::Settings)
                    .tooltip("本地模型与更新")
                    .on_click(cx.listener(|this, _, _, cx| this.script("openSettings()", cx))),
            )
            .child(
                Button::new("theme")
                    .small()
                    .ghost()
                    .rounded(px(18.))
                    .icon(if self.dark {
                        IconName::Sun
                    } else {
                        IconName::Moon
                    })
                    .tooltip("切换明暗外观")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.script("document.getElementById('theme').click()", cx)
                    })),
            )
            .child(
                Button::new("browser")
                    .small()
                    .ghost()
                    .rounded(px(18.))
                    .icon(IconName::ExternalLink)
                    .tooltip("在浏览器打开")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        let color = if self.dark { 0x15293be8 } else { 0xf6fdffce };
        v_flex()
            .size_full()
            .child(
                TitleBar::new()
                    .h(px(60.))
                    .pl(px(if win.is_fullscreen() { 12. } else { 88. }))
                    .pr_4()
                    .bg(rgba(color))
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_2()
                            .child(img(self.logo.clone()).size(px(34.)))
                            .when(global, |row| {
                                row.child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Memora"),
                                )
                            })
                            .when(!global, |row| {
                                row.child(
                                    Button::new("home")
                                        .small()
                                        .ghost()
                                        .rounded(px(12.))
                                        .label(format!(
                                            "‹  {}",
                                            if self.project_label.chars().count() > 17 {
                                                format!(
                                                    "…{}",
                                                    self.project_label
                                                        .chars()
                                                        .skip(
                                                            self.project_label.chars().count() - 16
                                                        )
                                                        .collect::<String>()
                                                )
                                            } else {
                                                self.project_label.clone()
                                            }
                                        ))
                                        .tooltip("返回全部项目")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.script("goToProject(0)", cx)
                                        })),
                                )
                            }),
                    )
                    .when(!global, |bar| {
                        bar.child(
                            h_flex()
                                .p_1()
                                .rounded_full()
                                .gap_1()
                                .bg(rgba(if self.dark { 0x06152366 } else { 0x60849214 }))
                                .children(tabs),
                        )
                    })
                    .child(tools),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(div().flex_1().min_w_0().h_full().child(self.page.clone()))
                    .when(self.dock_open, |row| {
                        row.when_some(self.dock.clone(), |row, dock| {
                            row.child(
                                div()
                                    .w(px((f32::from(win.bounds().size.width) * 0.36)
                                        .clamp(380., 590.)))
                                    .h_full()
                                    .min_h_0()
                                    .p_2()
                                    .child(
                                        div()
                                            .size_full()
                                            .rounded_xl()
                                            .overflow_hidden()
                                            .child(dock),
                                    ),
                            )
                        })
                    }),
            )
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let home = args
        .home
        .or_else(std::env::home_dir)
        .ok_or_else(|| anyhow::anyhow!("no home"))?;
    let db = match args.db {
        Some(path) => path,
        None => memora::default_database(&home)?,
    };
    if let Some(Mode::Mcp { agent }) = args.command {
        let project = args
            .project
            .ok_or_else(|| anyhow::anyhow!("MCP requires --project"))?;
        return memora::mcp::serve(memora::Center::open(db, project)?, agent);
    }
    let updater = std::sync::Arc::new(std::sync::Mutex::new(update::Updater::new(&home)));
    let app = Workbench::open(db.clone(), home, args.project, 0)?;
    let models = app.models.clone();
    let url = app.url();
    std::thread::spawn(move || app.run());
    gpui_kit::application()
        .with_assets(pero_chat_ui::assets::UiAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            native::appearance(false, cx);
            gpui_kit::component::set_locale("zh-CN");
            let cleanup = models.clone();
            cx.on_app_quit(move |_| {
                cleanup.lock().unwrap().stop_all();
                async {}
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let opts = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(14.), px(23.))),
                    ..TitleBar::title_bar_options()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1240.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(720.), px(540.))),
                window_background: WindowBackgroundAppearance::Blurred,
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(opts, cx, move |win, cx| {
                win.set_window_title("Memora");
                let origin = url.split('#').next().unwrap().to_owned();
                let (sender, events) = async_channel::unbounded::<String>();
                let notify = sender.clone();
                update::Updater::request(&updater, "auto", &notify);
                let page = cx.new(|cx| {
                    let builder = wry::WebViewBuilder::new()
                        .with_url(&url)
                        .with_incognito(true)
                        .with_initialization_script("window.memoraDesktop=true")
                        .with_transparent(true)
                        .with_ipc_handler(move |msg| {
                            let _ = sender.try_send(msg.into_body());
                        })
                        .with_navigation_handler(move |address| address.starts_with(&origin));
                    WebView::build(builder, win, cx).expect("Memora WebView")
                });
                cx.new(|cx| {
                    cx.spawn_in(win, async move |this, cx| {
                        while let Ok(msg) = events.recv().await {
                            if let Some(action) = msg.strip_prefix("updates:") {
                                update::Updater::request(&updater, action, &notify);
                                let state = updater.lock().unwrap();
                                if state.restart {
                                    let _ = cx.update(|_, cx| cx.quit());
                                    break;
                                }
                                let _ = this.update(cx, |this: &mut Desktop, cx| {
                                    this.script(
                                        &format!("window.showUpdate?.({})", state.state()),
                                        cx,
                                    )
                                });
                                continue;
                            }
                            if matches!(msg.as_str(), "pick" | "pick-model" | "pick-runtime") {
                                let folder = msg == "pick";
                                let picker = cx.update(|_, cx| {
                                    cx.prompt_for_paths(PathPromptOptions {
                                        files: !folder,
                                        directories: folder,
                                        multiple: false,
                                        prompt: Some(
                                            if folder {
                                                "打开项目"
                                            } else if msg == "pick-runtime" {
                                                "选择 llama-server"
                                            } else {
                                                "选择 GGUF 模型"
                                            }
                                            .into(),
                                        ),
                                    })
                                });
                                if let Ok(picker) = picker
                                    && let Ok(Ok(Some(paths))) = picker.await
                                    && let Some(path) = paths.first()
                                    && let Ok(encoded) = serde_json::to_string(path)
                                {
                                    let _ = this.update(cx, |this: &mut Desktop, cx| {
                                        match msg.as_str() {
                                            "pick-runtime" => {
                                                if models
                                                    .lock()
                                                    .unwrap()
                                                    .select_server(path)
                                                    .is_ok()
                                                {
                                                    this.script("refreshModels()", cx)
                                                } else {
                                                    this.script(
                                                        "toast('请选择 llama-server 可执行文件')",
                                                        cx,
                                                    )
                                                }
                                            }
                                            "pick-model" => {
                                                this.script(&format!("pickWeight({encoded})"), cx)
                                            }
                                            _ => this.script(&format!("openFolder({encoded})"), cx),
                                        }
                                    });
                                }
                                continue;
                            }
                            if this
                                .update_in(cx, |this: &mut Desktop, window, cx| {
                                    match msg.as_str() {
                                        s if s.starts_with("scope:") => {
                                            if let Some((id, label)) = s[6..].split_once(':') {
                                                this.scope = id.parse().unwrap_or_default();
                                                this.project_label = label.to_owned();
                                                this.dock_open = false;
                                                this.set_panel(window, cx);
                                            }
                                        }
                                        "native:toggle" => this.dock_open = !this.dock_open,
                                        s if s.starts_with("native:ask:") => {
                                            if let Ok(id) = s[11..].parse::<i64>()
                                                && let Some(dock) = &this.dock
                                            {
                                                this.dock_open = true;
                                                dock.update(cx, |dock, cx| dock.attach(id, cx));
                                            }
                                        }
                                        "dock:open" => this.dock_open = true,
                                        "dock:closed" => this.dock_open = false,
                                        "brief" => this.tab = 0,
                                        "inbox" => this.tab = 1,
                                        "lab" => this.tab = 2,
                                        "light" | "dark" => {
                                            this.dark = msg == "dark";
                                            native::appearance(this.dark, cx);
                                        }
                                        _ => return,
                                    }
                                    cx.notify();
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    Desktop {
                        page,
                        url,
                        tab: 0,
                        scope: 0,
                        project_label: String::new(),
                        dark: false,
                        dock_open: false,
                        dock: None,
                        db,
                        logo: std::sync::Arc::new(Image::from_bytes(
                            ImageFormat::Svg,
                            include_bytes!("../../web/memora.svg").to_vec(),
                        )),
                    }
                })
            })
            .expect("Memora window");
            cx.activate(true);
        });
    Ok(())
}
