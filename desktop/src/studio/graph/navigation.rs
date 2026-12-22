//! Route navigation over the relations of the Studio's immutable Git snapshot.
use super::*;
use gpui_graph::{Edge, GraphData, Node};
use std::collections::BTreeSet;

pub(super) const MAX_HOPS: usize = 12;
pub(super) const PATH_START: u32 = 0x079b99ff;
pub(super) const PATH_STEP: u32 = 0x528bc7ff;
pub(super) const PATH_END: u32 = 0xd69753ff;

/// One relationship and its evidence as exported by Code Graph. A route uses
/// these records even when traversing a relationship against its direction.
#[derive(Clone, Debug)]
pub(super) struct CallSite {
    pub(super) kind: String,
    pub(super) line: Option<usize>,
    pub(super) evidence_path: Option<String>,
    pub(super) resolution: String,
    pub(super) confidence: Option<f64>,
    pub(super) provenance: String,
}

impl CallSite {
    pub(super) fn from_relation(
        mut relation: memora_code::RevRelation,
        from: &str,
        to: &str,
    ) -> Self {
        Self::take_relation(&mut relation, from, to)
    }

    pub(super) fn take_relation(
        relation: &mut memora_code::RevRelation,
        from: &str,
        to: &str,
    ) -> Self {
        // DATA_FLOWS records can locate their evidence in the target file
        // (return propagation). Match the Code Graph export's source anchor.
        let evidence_path = if relation.kind == "DATA_FLOWS" {
            match relation.resolution.as_str() {
                "return_flow" => Some(to.to_owned()),
                "argument_flow" => Some(from.to_owned()),
                _ => None,
            }
        } else {
            None
        };
        Self {
            kind: std::mem::take(&mut relation.kind),
            line: (relation.line > 0).then_some(relation.line),
            evidence_path,
            resolution: std::mem::take(&mut relation.resolution),
            confidence: relation
                .confidence
                .is_finite()
                .then_some(relation.confidence),
            provenance: relation.provenance.as_str().to_owned(),
        }
    }

    pub(super) fn is_call(&self) -> bool {
        self.kind == "CALLS"
    }

    fn location(&self, path: &str) -> String {
        let path = self.evidence_path.as_deref().unwrap_or(path);
        self.line
            .map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"))
    }

    fn explanation(&self) -> String {
        let provenance = match self.provenance.as_str() {
            "extracted" => "抽取",
            "inferred" => "推断",
            "ambiguous" => "歧义",
            _ => "来源未知",
        };
        let mut text = format!("{} · {provenance}", self.kind);
        if let Some(confidence) = self.confidence {
            text.push_str(&format!(" · 置信度 {confidence:.2}"));
        }
        if !self.resolution.is_empty() {
            text.push_str(&format!(" · {}", self.resolution));
        }
        text
    }
}

pub(super) struct Navigation {
    start: Option<usize>,
    target: Option<usize>,
    directed: bool,
    route: Option<Vec<usize>>,
    drawn: bool,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            start: None,
            target: None,
            directed: true,
            route: None,
            drawn: false,
        }
    }
}

impl Navigation {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn has_route(&self) -> bool {
        self.route.is_some()
    }

    fn recompute(&mut self, graph: &Graph) {
        self.route = self.start.zip(self.target).and_then(|(a, b)| {
            let links = if self.directed {
                &graph.calls
            } else {
                &graph.relationships
            };
            analysis::shortest_path(links, a, b, self.directed, MAX_HOPS)
        });
        self.drawn = false;
    }
}

struct Step<'a> {
    from: usize,
    to: usize,
    reversed: bool,
    sites: Vec<&'a CallSite>,
}

impl Graph {
    fn route_step(&self, a: usize, b: usize, directed: bool) -> Step<'_> {
        // In an undirected shortest path, use the direction of an actual edge.
        // If both directions exist, prefer the direction the route traverses.
        let reversed = !directed && !self.relationships[a].outgoing.contains_key(&b);
        let (from, to) = if reversed { (b, a) } else { (a, b) };
        let sites = self
            .relation_sites
            .get(&(from, to))
            .into_iter()
            .flatten()
            .filter(|site| !directed || site.is_call())
            .collect();
        Step {
            from,
            to,
            reversed,
            sites,
        }
    }

    pub(super) fn route_map(&self, path: &[usize], directed: bool) -> GraphData {
        let nodes = path
            .iter()
            .enumerate()
            .map(|(j, &i)| {
                let (role, color, size) = if path.len() == 1 {
                    ("起点 / 终点", PATH_START, 16.)
                } else if j == 0 {
                    ("起点", PATH_START, 16.)
                } else if j + 1 == path.len() {
                    ("终点", PATH_END, 16.)
                } else {
                    ("中间节点", PATH_STEP, 12.)
                };
                Node::new(i.to_string(), self.symbols[i].name.clone(), role)
                    .color(rgba(color))
                    .size(size)
                    .property("位置", self.symbols[i].location())
            })
            .collect();
        let edges = path
            .windows(2)
            .map(|pair| {
                let step = self.route_step(pair[0], pair[1], directed);
                let kinds: BTreeSet<_> = step.sites.iter().map(|site| site.kind.as_str()).collect();
                let label = if kinds.is_empty() {
                    "关系".to_owned()
                } else {
                    let joined = kinds
                        .iter()
                        .take(2)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(" / ");
                    if kinds.len() > 2 {
                        format!("{joined} +{}", kinds.len() - 2)
                    } else {
                        joined
                    }
                };
                Edge::new(step.from.to_string(), step.to.to_string(), label)
                    .property("图谱证据", step.sites.len().to_string())
            })
            .collect();
        GraphData::new(nodes, edges)
    }
}

impl Studio {
    pub(super) fn draw_explore_selection(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(data) = self.graph.data.clone() else {
            return;
        };
        let navigation = &self.graph.navigation;
        if let Some(path) = &navigation.route {
            if navigation.drawn {
                self.network.update(cx, |net, cx| {
                    net.select_node(Some(&i.to_string()), false, cx);
                });
            } else {
                let graph = data.route_map(path, navigation.directed);
                self.draw_network(graph, i, cx);
                self.graph.navigation.drawn = true;
            }
        } else {
            self.draw_network(data.neighborhood(i), i, cx);
        }
    }

    fn update_route(&mut self, cx: &mut Context<Self>) {
        if let Some(data) = &self.graph.data {
            self.graph.navigation.recompute(data);
        }
        if let Some(i) = self.graph.selected {
            self.draw_explore_selection(i, cx);
        }
        cx.notify();
    }

    pub(super) fn navigation_panel(
        &self,
        data: &Graph,
        i: usize,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let nav = &self.graph.navigation;
        let mut panel = v(7.)
            .pt(px(10.))
            .border_t_1()
            .border_color(p.line())
            .child(heading("路径导航", 14., p))
            .child(
                h(4.)
                    .flex_wrap()
                    .child(
                        button("path-start", "设为起点", Btn::Secondary, p).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.graph.navigation.start = Some(i);
                                this.graph.scope = None;
                                this.update_route(cx);
                            },
                        )),
                    )
                    .child(
                        button("path-target", "设为终点", Btn::Secondary, p).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.graph.navigation.target = Some(i);
                                this.graph.scope = None;
                                this.update_route(cx);
                            },
                        )),
                    ),
            );
        if nav.start.is_none() && nav.target.is_none() {
            return panel.child(muted(
                "从符号列表或图上选两个符号，查看它们之间的最短路径。",
                p,
            ));
        }
        for (role, endpoint) in [("起点", nav.start), ("终点", nav.target)] {
            panel = panel.child(if let Some(n) = endpoint {
                v(2.)
                    .id(if role == "起点" {
                        "path-from"
                    } else {
                        "path-to"
                    })
                    .cursor_pointer()
                    .rounded(px(5.))
                    .px(px(5.))
                    .py(px(3.))
                    .hover(move |s| s.bg(p.hover()))
                    .child(
                        h(5.).child(muted(role, p)).child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(13.))
                                .text_color(p.ink())
                                .child(data.symbols[n].name.clone()),
                        ),
                    )
                    .child(
                        muted(data.symbols[n].location(), p)
                            .text_size(px(11.))
                            .truncate(),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_graph(View::Explore, n, cx)),
                    )
                    .into_any_element()
            } else {
                muted(format!("{role}尚未选择"), p).into_any_element()
            });
        }
        panel = panel.child(
            h(4.)
                .flex_wrap()
                .child(
                    button(
                        "path-directed",
                        "有向调用链",
                        if nav.directed {
                            Btn::Primary
                        } else {
                            Btn::Secondary
                        },
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.graph.navigation.directed = true;
                        this.update_route(cx);
                    })),
                )
                .child(
                    button(
                        "path-semantic",
                        "语义最短路径",
                        if !nav.directed {
                            Btn::Primary
                        } else {
                            Btn::Secondary
                        },
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.graph.navigation.directed = false;
                        this.update_route(cx);
                    })),
                )
                .child(
                    button("path-clear", "清除", Btn::Ghost, p).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.graph.navigation.clear();
                            if let Some(i) = this.graph.selected {
                                this.draw_explore_selection(i, cx);
                            }
                            cx.notify();
                        },
                    )),
                ),
        );
        if nav.start.is_none() || nav.target.is_none() {
            return panel.child(muted("继续选择另一端的符号。", p));
        }
        let Some(path) = &nav.route else {
            return panel.child(muted(
                format!(
                    "在当前 Git 版本的已解析{}中，未找到 {MAX_HOPS} 跳以内的路径。",
                    if nav.directed {
                        "调用关系"
                    } else {
                        "语义关系"
                    }
                ),
                p,
            ));
        };
        if path.len() == 1 {
            return panel.child(muted("起点与终点相同 · 0 跳", p));
        }
        panel = panel.child(heading(
            format!(
                "{} 跳 · {}",
                path.len() - 1,
                if nav.directed {
                    "调用链"
                } else {
                    "语义路径"
                }
            ),
            13.,
            p,
        ));
        if !path.contains(&i) {
            panel = panel.child(muted(
                "当前查看的符号在路径之外，可将其设为新的起点或终点。",
                p,
            ));
        }
        for (j, &n) in path.iter().enumerate() {
            let symbol = &data.symbols[n];
            panel = panel.child(
                v(2.)
                    .id(("path-symbol", n))
                    .cursor_pointer()
                    .rounded(px(5.))
                    .bg(if i == n { p.wash() } else { rgba(0).into() })
                    .px(px(6.))
                    .py(px(5.))
                    .hover(move |s| s.bg(p.hover()))
                    .child(heading(&symbol.name, 13., p).truncate())
                    .child(muted(symbol.location(), p).text_size(px(11.)).truncate())
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_graph(View::Explore, n, cx)),
                    ),
            );
            let Some(&next) = path.get(j + 1) else {
                continue;
            };
            let step = data.route_step(n, next, nav.directed);
            let mut evidence = v(3.)
                .pl(px(9.))
                .ml(px(7.))
                .border_l_1()
                .border_color(p.line())
                .child(
                    muted(
                        if step.reversed {
                            "↑ 反向经过关系"
                        } else {
                            "↓ 沿关系方向"
                        },
                        p,
                    )
                    .text_size(px(11.)),
                );
            if step.sites.is_empty() {
                evidence = evidence.child(muted("关系没有可显示的来源记录", p));
            }
            // Preserve individual evidence sites and expose the original source
            // direction, including when a shortest path runs in reverse.
            for (site_index, site) in step.sites.iter().take(4).enumerate() {
                let path = site
                    .evidence_path
                    .clone()
                    .unwrap_or_else(|| data.symbols[step.from].path.clone());
                let owner =
                    if data.symbols[step.to].path == path && data.symbols[step.from].path != path {
                        step.to
                    } else {
                        step.from
                    };
                let location = muted(site.location(&path), p).text_size(px(11.)).truncate();
                evidence = evidence.child(muted(site.explanation(), p).text_size(px(11.)));
                if let Some(line) = site.line {
                    evidence = evidence.child(
                        div()
                            .id(("route-site", j * 4 + site_index))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover()))
                            .child(location)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.show_graph_site(owner, path.clone(), line, cx)
                            })),
                    );
                } else {
                    evidence = evidence.child(location);
                }
            }
            if step.sites.len() > 4 {
                evidence = evidence.child(
                    muted(format!("另有 {} 条关系证据", step.sites.len() - 4), p)
                        .text_size(px(11.)),
                );
            }
            panel = panel.child(evidence);
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_relation_preserves_site_and_provenance() {
        let relation = |kind: &str, line, resolution: &str| memora_code::RevRelation {
            kind: kind.into(),
            line,
            resolution: resolution.into(),
            from_id: "a".into(),
            to_id: "b".into(),
            confidence: 0.8,
            provenance: memora_code::Provenance::Inferred,
            call_name: String::new(),
            call_receiver: String::new(),
        };
        let site =
            CallSite::from_relation(relation("CALLS", 19, "receiver_type"), "lib.rs", "other.rs");
        assert!(site.is_call());
        assert_eq!(site.location("lib.rs"), "lib.rs:19");
        assert!(
            site.explanation()
                .contains("推断 · 置信度 0.80 · receiver_type")
        );
        let unknown = CallSite::from_relation(relation("TESTS", 0, ""), "test.rs", "lib.rs");
        assert!(!unknown.is_call());
        assert_eq!(unknown.location("test.rs"), "test.rs");
        let returned = CallSite::from_relation(
            relation("DATA_FLOWS", 41, "return_flow"),
            "producer.rs",
            "consumer.rs",
        );
        assert_eq!(returned.location("producer.rs"), "consumer.rs:41");
    }
}
