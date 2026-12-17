use anyhow::Result;
use clap::Parser;
use gpui_kit::{
    component::{
        Sizable, TitleBar,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    *,
};
use gpui_webview::WebView;
use memora::{Center, web::Workbench};
use std::path::PathBuf;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = ".")]
    project: PathBuf,
    #[arg(long)]
    db: Option<PathBuf>,
}

struct Desktop {
    page: Entity<WebView>,
    url: String,
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let url = self.url.clone();
        v_flex()
            .size_full()
            .child(
                TitleBar::new().child(
                    h_flex()
                        .w_full()
                        .pr_2()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("本地工作台"),
                        )
                        .child(
                            Button::new("browser")
                                .small()
                                .ghost()
                                .label("在浏览器中打开 ↗")
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        ),
                ),
            )
            .child(div().flex_1().min_h_0().w_full().child(self.page.clone()))
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let db = match args.db {
        Some(path) => path,
        None => memora::default_database(&PathBuf::from(std::env::var("HOME")?))?,
    };
    let app = Workbench::bind(Center::open(db, args.project)?, 0)?;
    let url = app.url();
    std::thread::spawn(move || app.run());
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let opts = WindowOptions {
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
                let page = cx.new(|cx| {
                    let builder = wry::WebViewBuilder::new()
                        .with_url(&url)
                        .with_incognito(true)
                        .with_initialization_script("window.memoraDesktop=true")
                        .with_transparent(true)
                        .with_navigation_handler(move |address| address.starts_with(&origin));
                    WebView::build(builder, win, cx).expect("Memora WebView")
                });
                cx.new(|_| Desktop { page, url })
            })
            .expect("Memora window");
            cx.activate(true);
        });
    Ok(())
}
