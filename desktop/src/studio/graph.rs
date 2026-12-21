//! A single immutable Git revision backs all three views.
mod canvas;
mod lsp;
pub(super) mod panels;
mod source;
use super::*;
use gpui_kit::component::{
    Selectable,
    button::{Button, ButtonVariants},
};
use gpui_kit::{AnyElement, StatefulInteractiveElement, component::scroll::ScrollableElement};
use memora_runtime::MemoraService;
use std::collections::BTreeMap;
use theme::{Btn, button, h, heading, muted, v};

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
enum View {
    #[default]
    Architecture,
    Explore,
    Impact,
}

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    project: i64,
    loading: bool,
    view: View,
    data: Option<Arc<Graph>>,
    status: String,
    selected: Option<usize>,
    inspected: Option<usize>,
    scope: Option<String>,
    pub(super) limit: usize,
    detail: Detail,
    request: u64,
}

#[derive(Default)]
struct Detail {
    source: source::Preview,
    affected: Vec<(String, usize)>,
    via: HashMap<usize, usize>,
    note: String,
}

struct Symbol {
    name: String,
    path: String,
    start: usize,
    end: usize,
    test: bool,
    module: String,
}
impl Symbol {
    fn location(&self) -> String {
        format!("{}:{}", self.path, self.start)
    }
}
#[derive(Default)]
struct Links {
    incoming: BTreeMap<usize, usize>,
    outgoing: BTreeMap<usize, usize>,
}
fn connect(links: &mut [Links], a: usize, b: usize) {
    *links[a].outgoing.entry(b).or_default() += 1;
    *links[b].incoming.entry(a).or_default() += 1;
}

struct Graph {
    lsp: async_lock::Mutex<lsp::Session>,
    latest: std::sync::atomic::AtomicU64,
    service: Mutex<MemoraService>,
    root: String,
    rev: String,
    subject: String,
    symbols: Vec<Symbol>,
    calls: Vec<Links>,
    modules: Vec<String>,
    dependencies: Vec<Links>,
    changes: Vec<(String, String, Option<usize>)>,
    ids: HashMap<String, usize>,
}

fn module(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}
impl Graph {
    fn load(root: String) -> anyhow::Result<Self> {
        let service = MemoraService::open(":memory:", &root)?;
        let (commit, diff) = service.code_commit("HEAD")?;
        let snapshot = service.code_snapshot_head(&commit.id)?;
        let mut symbols = Vec::new();
        let mut ids = HashMap::new();
        let mut edges = Vec::new();
        for line in snapshot.lines() {
            let record: Value = serde_json::from_str(line)?;
            let field = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
            match field("record_type").as_str() {
                "symbol" => {
                    let path = field("path");
                    ids.insert(field("id"), symbols.len());
                    let qualified = field("qualified");
                    symbols.push(Symbol {
                        name: if qualified.is_empty() {
                            field("name")
                        } else {
                            qualified
                        },
                        module: module(&path).into(),
                        path,
                        start: record["start"].as_u64().unwrap_or(1) as usize,
                        end: record["end"].as_u64().unwrap_or(1) as usize,
                        test: record["is_test"] == true,
                    });
                }
                "relation" if record["type"] == "CALLS" || record["type"] == "IMPORTS" => {
                    edges.push((field("from_id"), field("to_id"), record["type"] == "CALLS"))
                }
                _ => {}
            }
        }
        let mut modules: Vec<_> = symbols.iter().map(|s| s.module.clone()).collect();
        modules.sort();
        modules.dedup();
        let mut dependencies: Vec<_> = modules.iter().map(|_| Links::default()).collect();
        let mut calls: Vec<_> = symbols.iter().map(|_| Links::default()).collect();
        let directory = |id: &str| {
            let dir = if let Some(path) = id.strip_prefix("file:") {
                module(path)
            } else {
                &symbols[*ids.get(id)?].module
            };
            modules.binary_search_by(|m| m.as_str().cmp(dir)).ok()
        };
        for (from, to, call) in edges {
            if call && let (Some(&a), Some(&b)) = (ids.get(&from), ids.get(&to)) {
                connect(&mut calls, a, b)
            }
            if let (Some(a), Some(b)) = (directory(&from), directory(&to))
                && a != b
            {
                connect(&mut dependencies, a, b)
            }
        }
        let mut changes = Vec::new();
        for file in diff.files {
            for change in file.changes {
                let target = change
                    .stable_id
                    .as_ref()
                    .and_then(|id| ids.get(id))
                    .copied();
                changes.push((
                    change.name,
                    format!("{} · {}", change.kind, file.path),
                    target,
                ));
            }
        }
        Ok(Self {
            root,
            lsp: Default::default(),
            latest: Default::default(),
            service: Mutex::new(service),
            rev: commit.id,
            subject: commit.subject,
            symbols,
            calls,
            modules,
            dependencies,
            changes,
            ids,
        })
    }

    fn detail(&self, index: usize, impact: bool) -> anyhow::Result<Detail> {
        let s = &self.symbols[index];
        let mut result = Detail::default();
        let output = std::process::Command::new("git")
            .current_dir(&self.root)
            .args(["cat-file", "blob", &format!("{}:./{}", self.rev, s.path)])
            .output()?;
        result.source = if output.status.success() {
            source::Preview::new(
                &s.path,
                &String::from_utf8_lossy(&output.stdout),
                s.start,
                s.end,
            )
        } else {
            source::Preview::message("无法读取此版本的源码")
        };
        if impact {
            let service = self
                .service
                .lock()
                .map_err(|_| anyhow::anyhow!("索引不可用"))?;
            let report = service.code_impact_head(&self.rev, &s.name, Some(&s.path), 3)?;
            if report.definitions.len() != 1 {
                result.note = "无法唯一定位符号，未计算影响".into();
                return Ok(result);
            }
            let mut seen = HashSet::new();
            let mut add = |id: &str, label: String| {
                if let Some(&n) = self.ids.get(id)
                    && seen.insert(n)
                {
                    result.affected.push((label, n))
                }
            };
            for test in report.tests {
                add(&test.id, "关联测试".into())
            }
            for item in report
                .callers
                .into_iter()
                .chain(report.type_consumers)
                .chain(report.implementors)
                .chain(report.field_readers)
                .chain(report.field_writers)
            {
                if let Some(&n) = self.ids.get(&item.symbol.id)
                    && let Some(parent) = item.via_id.as_ref().and_then(|id| self.ids.get(id))
                {
                    result.via.entry(n).or_insert(*parent);
                }
                add(
                    &item.symbol.id,
                    format!("{} · {} 跳", item.relation, item.depth),
                )
            }
            result.note = format!(
                "静态分析 · 最多 3 跳 · {} 个关联符号",
                result.affected.len()
            );
        }
        Ok(result)
    }
}

impl Studio {
    pub fn show_graph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project == 0 {
            return;
        }
        self.page = Page::Graph;
        self.emit_page(cx);
        if self.graph.project != self.project {
            self.graph_search
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.reload_graph(cx);
        }
        cx.notify();
    }

    fn reload_graph(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self
            .current()
            .and_then(|p| p["path"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        if self.graph.loading && self.graph.project == self.project {
            return;
        }
        let generation = self.graph.generation + 1;
        let project = self.project;
        let view = if self.graph.project == project {
            self.graph.view
        } else {
            View::Architecture
        };
        self.graph = State {
            view,
            generation,
            project,
            loading: true,
            status: "正在读取 Git HEAD 和代码关系…".into(),
            limit: 40,
            ..Default::default()
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Graph::load(root) })
                .await;
            this.update(cx, |this, cx| {
                if this.graph.generation != generation {
                    return;
                }
                this.graph.loading = false;
                match result {
                    Ok(data) => {
                        this.graph.data = Some(Arc::new(data));
                        this.graph.status.clear();
                        this.select_first_graph_node(cx);
                    }
                    Err(e) => {
                        this.graph.status = format!("无法加载代码图谱，请确认项目有 Git 提交。{e}")
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_graph(&mut self, view: View, i: usize, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        let same_overview = g.view == View::Architecture && g.selected.is_some();
        g.view = view;
        g.selected = Some(i);
        g.inspected = None;
        g.request += 1;
        g.detail = Detail::default();
        cx.notify();
        match view {
            View::Architecture if same_overview => self.network.update(cx, |net, cx| {
                net.expand_group(canvas::group(&data.modules[i]), cx);
                net.select_node(Some(&i.to_string()), false, cx)
            }),
            View::Architecture => self.draw_network(data.architecture(), i, cx),
            View::Explore => {
                self.draw_network(data.neighborhood(i), i, cx);
                self.read_graph_detail(i, cx);
            }
            View::Impact => {
                if let Some(index) = data.changes[i].2 {
                    self.draw_network(data.impact_map(index, &Detail::default()), index, cx);
                    self.read_graph_detail(index, cx);
                } else {
                    g.detail.note = "当前版本中没有对应定义，无法追踪影响。".into();
                    self.network.update(cx, |net, cx| net.clear(cx));
                }
            }
        }
    }

    fn read_graph_detail(&mut self, index: usize, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        let view = g.view;
        g.request += 1;
        g.detail = Detail::default();
        g.detail.source = source::Preview::message("正在读取…");
        let key = (g.generation, g.request);
        data.latest
            .store(key.1, std::sync::atomic::Ordering::Release);
        let worker = data.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.detail(index, view == View::Impact) })
                .await;
            let mut preview = result.as_ref().ok().map(|d| d.source.clone());
            this.update(cx, |this, cx| {
                let g = &mut this.graph;
                if (g.generation, g.request) == key
                    && g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data))
                {
                    g.detail = result.unwrap_or_else(|e| Detail {
                        note: e.to_string(),
                        ..Default::default()
                    });
                    if view == View::Impact
                        && let Some(d) = &g.data
                    {
                        let map = d.impact_map(index, &g.detail);
                        this.draw_network(map, index, cx);
                    }
                    cx.notify();
                } else {
                    preview = None;
                }
            })
            .ok();
            let Some(mut preview) = preview else { return };
            let identity = data.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut session = data.lsp.lock().await;
                    if data.latest.load(std::sync::atomic::Ordering::Acquire) != key.1 {
                        return None;
                    }
                    let s = &data.symbols[index];
                    preview.apply(session.query(&data.root, &data.rev, &s.path).await);
                    Some(preview)
                })
                .await;
            if let Some(source) = result {
                this.update(cx, |this, cx| {
                    let g = &mut this.graph;
                    if (g.generation, g.request) == key
                        && g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &identity))
                    {
                        g.detail.source = source;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn switch_graph(
        &mut self,
        view: View,
        scope: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.graph_search
            .update(cx, |s, cx| s.set_value("", window, cx));
        let g = &mut self.graph;
        g.scope = scope;
        g.limit = 40;
        g.view = view;
        self.select_first_graph_node(cx);
    }

    fn select_first_graph_node(&mut self, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let view = g.view;
        g.selected = None;
        g.request += 1;
        self.network.update(cx, |net, cx| net.clear(cx));
        if let Some(data) = &g.data {
            let first = match view {
                View::Architecture => data
                    .dependencies
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, l)| l.incoming.len() + l.outgoing.len())
                    .map(|(i, _)| i),
                View::Explore => data
                    .symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| g.scope.as_ref().is_none_or(|m| m == &s.module))
                    .max_by_key(|(i, _)| {
                        let l = &data.calls[*i];
                        (
                            l.incoming.len().min(l.outgoing.len()).min(4),
                            std::cmp::Reverse((l.incoming.len() + l.outgoing.len()).abs_diff(12)),
                        )
                    })
                    .map(|(i, _)| i),
                View::Impact => (!data.changes.is_empty()).then_some(0),
            };
            if let Some(i) = first {
                self.select_graph(view, i, cx)
            }
        }
        cx.notify();
    }

    pub(super) fn graph_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let g = &self.graph;
        let p = self.palette();
        let mut tabs = h(2.).bg(p.line()).rounded(px(10.)).p(px(3.));
        for (idx, (view, title)) in [
            (View::Architecture, "架构"),
            (View::Explore, "探索"),
            (View::Impact, "影响"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = g.view == view;
            tabs = tabs.child(
                div()
                    .id(("graph-tab", idx))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .px(px(15.))
                    .py(px(5.))
                    .bg(if active { p.surface() } else { rgba(0).into() })
                    .text_color(if active { p.strong() } else { p.muted() })
                    .text_size(px(13.))
                    .hover(move |s| s.text_color(p.ink()))
                    .child(title)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_graph(view, None, window, cx)
                    })),
            );
        }
        let focus = self.graph_panels.focus;
        let compact = self.graph_panels.compact();
        let mut header = h(12.).child(tabs);
        if let Some(d) = &g.data
            && !focus
            && !compact
        {
            header = header
                .child(theme::icon("branch", p.soft_hex(), 15.))
                .child(muted(format!("HEAD  {}", &d.rev[..8]), p))
                .child(muted(
                    format!("{} 目录  ·  {} 符号", d.modules.len(), d.symbols.len()),
                    p,
                ));
        }
        let page = v(0.)
            .size_full()
            .rounded(px(18.))
            .bg(p.sheet())
            .border_1()
            .border_color(p.line())
            .overflow_hidden()
            .child(
                header
                    .px(px(14.))
                    .py(px(10.))
                    .bg(p.glass())
                    .border_b_1()
                    .border_color(p.line())
                    .child(div().flex_1())
                    .children((!focus).then(|| {
                        Button::new("graph-refresh")
                            .ghost()
                            .icon(theme::stroke_icon("refresh"))
                            .tooltip(g.data.as_ref().map_or_else(
                                || "刷新 HEAD".into(),
                                |d| format!("刷新 HEAD · {}", d.subject),
                            ))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.graph_search.update(cx, |s, cx| s.set_value("", w, cx));
                                this.reload_graph(cx)
                            }))
                    }))
                    .child(self.layout_buttons(cx)),
            );
        let Some(data) = &g.data else {
            return page
                .child(muted(&g.status, p).p(px(16.)))
                .into_any_element();
        };
        let d = data.as_ref();
        let query = self.graph_search.read(cx).value().trim().to_lowercase();
        let mut list = v(2.);
        let mut total = 0;
        let count = match g.view {
            View::Architecture => d.modules.len(),
            View::Explore => d.symbols.len(),
            View::Impact => d.changes.len(),
        };
        let view = g.view;
        for i in 0..count {
            let (title, subtitle) = match view {
                View::Architecture => (
                    &d.modules[i],
                    format!(
                        "{} 依赖  ·  {} 被依赖",
                        d.dependencies[i].outgoing.len(),
                        d.dependencies[i].incoming.len()
                    ),
                ),
                View::Explore => {
                    let s = &d.symbols[i];
                    if g.scope.as_ref().is_some_and(|m| m != &s.module) {
                        continue;
                    }
                    if query.is_empty() && total >= g.limit {
                        total += 1;
                        continue;
                    }
                    (&s.name, s.location())
                }
                View::Impact => (&d.changes[i].0, d.changes[i].1.clone()),
            };
            if !query.is_empty()
                && !title.to_lowercase().contains(&query)
                && !subtitle.to_lowercase().contains(&query)
            {
                continue;
            }
            total += 1;
            if total > g.limit {
                continue;
            }
            let selected = g.selected == Some(i);
            let mut row = v(2.)
                .id(("graph-index", i))
                .rounded(px(7.))
                .px(px(8.))
                .py(px(7.))
                .cursor_pointer()
                .bg(if selected { p.wash() } else { rgba(0).into() })
                .hover(move |s| s.bg(p.line()));
            let label = div()
                .text_size(px(13.))
                .text_color(if selected { p.strong() } else { p.text() })
                .truncate()
                .child(title.clone());
            if view == View::Architecture {
                let links = &d.dependencies[i];
                row = row.child(
                    h(7.)
                        .child(theme::icon(
                            "folder",
                            if selected {
                                p.accent_hex()
                            } else {
                                p.soft_hex()
                            },
                            14.,
                        ))
                        .child(label.flex_1().min_w(px(0.)))
                        .child(
                            muted((links.incoming.len() + links.outgoing.len()).to_string(), p)
                                .text_size(px(11.)),
                        ),
                );
            } else {
                row = row
                    .child(label)
                    .child(muted(subtitle, p).text_size(px(11.)).truncate());
            }
            list = list.child(
                row.on_click(cx.listener(move |this, _, _, cx| this.select_graph(view, i, cx))),
            );
        }
        if total == 0 {
            list = list.child(muted(
                if view == View::Impact && count == 0 {
                    "本次提交没有符号变更"
                } else {
                    "没有匹配项"
                },
                p,
            ))
        }
        if total > g.limit {
            list = list.child(
                button(
                    "graph-more",
                    format!("显示更多 · 共 {total} 项"),
                    Btn::Secondary,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.graph.limit += 40;
                    cx.notify()
                })),
            )
        }
        let mut left = v(10.)
            .pl(px(10.))
            .pt(px(12.))
            .size_full()
            .min_h(px(0.))
            .child(theme::search_box(&self.graph_search, "filter", p));
        left = left.child(
            h(4.)
                .px(px(7.))
                .child(
                    muted(
                        match view {
                            View::Architecture => "目录",
                            View::Explore => "符号",
                            View::Impact => "变更",
                        },
                        p,
                    )
                    .flex_1(),
                )
                .child(muted(total.to_string(), p)),
        );
        if let Some(scope) = &g.scope {
            left = left.child(
                button("graph-scope", format!("×  {scope}"), Btn::Secondary, p)
                    .truncate()
                    .on_click(
                        cx.listener(|this, _, w, cx| this.switch_graph(View::Explore, None, w, cx)),
                    ),
            );
        }
        if view == View::Impact {
            left = left.child(muted("最近提交 · 相对第一父提交", p))
        }
        left = left.child(
            div()
                .id("graph-list")
                .min_h(px(0.))
                .flex_1()
                .overflow_y_scrollbar()
                .child(list),
        );

        let Some(i) = g.selected else {
            return page
                .child(theme::muted("当前视图没有可展示的节点", p))
                .into_any_element();
        };
        let mut info = v(10.).pr(px(14.)).pl(px(4.)).py(px(16.));
        let network = self.network.read(cx);
        let selected_group = match network.selection() {
            gpui_graph::Selection::Group(group) => Some(group),
            gpui_graph::Selection::Node(node) => node
                .group
                .and_then(|id| network.group(&id))
                .filter(|group| group.collapsed),
            _ => None,
        };
        match view {
            View::Architecture if selected_group.is_some() => {
                let group = selected_group.unwrap();
                info = info
                    .child(muted("模块详情", p))
                    .child(heading(group.label.to_string(), 17., p))
                    .child(muted(format!("{} 个目录", group.size), p))
                    .child(div().h(px(1.)).bg(p.line()));
                for member in network.group_members(&group.id) {
                    let Ok(n) = member.id.parse::<usize>() else {
                        continue;
                    };
                    info = info.child(
                        h(7.)
                            .child(theme::icon("folder", p.soft_hex(), 14.))
                            .id(("member", n))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover()))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(p.text())
                                    .child(d.modules[n].clone()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_graph(View::Architecture, n, cx)
                            })),
                    );
                }
            }
            View::Architecture => {
                let name = d.modules[i].clone();
                let links = &d.dependencies[i];
                info = info
                    .child(muted("目录详情", p))
                    .child(heading(name.clone(), 16., p))
                    .child(
                        button("graph-drill", "探索符号 →", Btn::Secondary, p).on_click(
                            cx.listener(move |this, _, w, cx| {
                                this.switch_graph(View::Explore, Some(name.clone()), w, cx)
                            }),
                        ),
                    );
                for (title, items) in [
                    ("依赖此目录", &links.incoming),
                    ("此目录依赖", &links.outgoing),
                ] {
                    info = info.child(heading(format!("{title}  ·  {}", items.len()), 14., p));
                    let mut ordered: Vec<_> = items.iter().collect();
                    ordered.sort_by_key(|(_, weight)| std::cmp::Reverse(**weight));
                    for (&n, weight) in ordered {
                        info = info.child(
                            h(4.)
                                .id((title, n))
                                .cursor_pointer()
                                .hover(move |s| s.bg(p.hover()))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(13.))
                                        .text_color(p.text())
                                        .truncate()
                                        .child(d.modules[n].clone()),
                                )
                                .child(muted(weight.to_string(), p))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_graph(View::Architecture, n, cx)
                                })),
                        );
                    }
                }
            }
            View::Explore => {
                let s = &d.symbols[i];
                info = info
                    .child(muted("符号详情", p))
                    .child(heading(&s.name, 16., p))
                    .child(muted(s.location(), p))
                    .child(muted(
                        format!(
                            "{} 调用者 · {} 被调用者",
                            d.calls[i].incoming.len(),
                            d.calls[i].outgoing.len()
                        ),
                        p,
                    ))
                    .child(
                        button("graph-expand", "展开邻居", Btn::Secondary, p).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(d) = &this.graph.data {
                                    this.network.update(cx, |net, cx| {
                                        net.merge(d.neighborhood(i), Some(&i.to_string()), cx)
                                    });
                                    cx.notify();
                                }
                            }),
                        ),
                    );
            }
            View::Impact => {
                info = info
                    .child(muted("变更影响", p))
                    .child(heading(&d.changes[i].0, 16., p))
                    .child(muted(&d.changes[i].1, p))
                    .child(muted(&g.detail.note, p));
                if let Some(n) = g.inspected
                    && Some(n) != d.changes[i].2
                {
                    info = info
                        .child(heading(&d.symbols[n].name, 14., p))
                        .child(muted(d.symbols[n].location(), p))
                        .child(
                            button("inspect-impact", "探索该符号 →", Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.graph_search.update(cx, |s, cx| s.set_value("", w, cx));
                                    this.select_graph(View::Explore, n, cx);
                                }),
                            ),
                        );
                }
            }
        }
        if view != View::Architecture && !g.detail.source.text.is_empty() {
            info = info
                .child(heading(
                    if view == View::Impact {
                        "变更源码"
                    } else {
                        "源码"
                    },
                    14.,
                    p,
                ))
                .child(g.detail.source.render(p));
        }
        let inspector = div()
            .id(("graph-body", g.request as usize))
            .size_full()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .child(info);
        let layout = self.graph_split(left, inspector, cx);
        page.child(layout).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_graph_connects_directories_symbols_changes_and_tests() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(root)
                    .args([
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.org",
                        "-c",
                        "commit.gpgsign=false"
                    ])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::create_dir(root.join("src"))?;
        std::fs::create_dir(root.join("tests"))?;
        std::fs::write(root.join("src/lib.py"), "def target():\n    return 1\n")?;
        std::fs::write(
            root.join("tests/test_check.py"),
            "from src.lib import target\ndef caller():\n    target()\ndef test_check():\n    caller()\n",
        )?;
        std::fs::write(root.join("lib.py"), "# unrelated file\n")?;
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        std::fs::write(root.join("src/lib.py"), "def target():\n    return 2\n")?;
        git(&["commit", "-qam", "second"]);
        std::fs::write(root.join("src/lib.py"), "uncommitted")?;
        let nested = Graph::load(root.join("src").display().to_string())?;
        let symbol = nested
            .symbols
            .iter()
            .position(|s| s.name == "target")
            .unwrap();
        assert!(
            nested
                .detail(symbol, false)?
                .source
                .text
                .contains("return 2")
        );
        let d = Graph::load(root.display().to_string())?;
        assert_eq!(d.modules, ["src", "tests"]);
        assert!(d.dependencies[1].outgoing.contains_key(&0));
        let target = d.changes[0].2.expect("target");
        assert_eq!(d.symbols[target].name, "target");
        assert_eq!(d.calls[target].incoming.len(), 1);
        let detail = d.detail(target, true)?;
        assert!(detail.source.text.contains("return 2"));
        let overview = d.architecture();
        assert_eq!(overview.nodes.len(), 2);
        assert!(
            overview
                .edges
                .iter()
                .any(|edge| edge.source == "1" && edge.target == "0")
        );
        let calls = d.neighborhood(target);
        assert_eq!(calls.nodes.len(), 2);
        assert_eq!(calls.edges.len(), 1);
        let impact = d.impact_map(target, &detail);
        assert_eq!(impact.nodes.len(), 3);
        let caller = calls.edges[0].source.clone();
        assert!(
            impact.edges.iter().any(|edge| edge.target == caller),
            "indirect test should lead to its caller"
        );
        assert!(impact.nodes.iter().any(|node| node.category == "关联测试"));
        assert!(
            detail
                .affected
                .iter()
                .any(|(label, n)| label == "关联测试" && d.symbols[*n].name == "test_check"),
            "{:?}",
            detail.affected
        );
        Ok(())
    }

    #[test]
    #[ignore = "loads the current checkout"]
    fn inspect_checkout() -> anyhow::Result<()> {
        let d = Graph::load(std::fs::canonicalize("..")?.display().to_string())?;
        eprintln!(
            "{} modules {} symbols {} changes {} mapped {} calls",
            d.modules.len(),
            d.symbols.len(),
            d.changes.len(),
            d.changes.iter().filter(|c| c.2.is_some()).count(),
            d.calls.iter().map(|c| c.outgoing.len()).sum::<usize>()
        );
        assert!(d.dependencies.iter().any(|l| !l.outgoing.is_empty()));
        if let Some(i) = d.changes.iter().find_map(|c| c.2) {
            eprintln!("{} {}", d.symbols[i].name, d.detail(i, true)?.note);
        }
        Ok(())
    }
}
