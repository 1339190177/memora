//! Project the revision graph onto a persistent native canvas. Never rebuild the
//! simulation during rendering, scrolling, or a change of inspector selection.
use super::*;
use gpui_graph::{
    Edge, ForceConfig, GraphColors, GraphData, NetworkGraph, NetworkGraphEvent, Node, Selection,
};
use std::collections::BTreeSet;

const FOCUS: u32 = 0x079b99ff;
const IN: u32 = 0x8064d9ff;
const OUT: u32 = 0x3782d5ff;
const CHANGE: u32 = 0xe65968ff;
const AFFECTED: u32 = 0xe78c30ff;
const TEST: u32 = 0x357de1ff;
pub(super) const NEIGHBOR_LIMIT: usize = 32;

fn colors(p: Palette, cx: &App) -> GraphColors {
    let mut c = GraphColors::from_theme(cx);
    c.background = rgba(0).into();
    c.foreground = p.ink();
    c.surface = p.sheet();
    c.muted = p.muted();
    c.edge = p.text().opacity(0.42);
    c.edge_active = p.accent();
    c.selection = p.strong();
    c.focus_ring = p.line();
    c
}

impl Graph {
    pub(super) fn architecture(&self) -> GraphData {
        let mut counts = HashMap::new();
        for s in &self.symbols {
            *counts.entry(s.module.as_str()).or_insert(0usize) += 1;
        }
        let mut edges = Vec::new();
        let nodes = self
            .modules
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let count = counts.get(path.as_str()).copied().unwrap_or_default();
                for (j, weight) in &self.dependencies[i].outgoing {
                    edges.push(Edge::new(i.to_string(), j.to_string(), weight.to_string()));
                }
                let label = path.strip_prefix("crates/").unwrap_or(path);
                let community = self.community_label(i);
                let degree = analysis::degree(&self.dependencies[i], i, |_| true).0;
                Node::new(i.to_string(), label.to_owned(), community.clone())
                    .group(self.architecture_group(i))
                    .property("目录", path.clone())
                    .property("社区", community)
                    .property("邻居目录", degree.to_string())
                    .property("符号", count.to_string())
                    .size(7. + (degree as f32).sqrt().min(22.) * 2.)
            })
            .collect();
        GraphData::new(nodes, edges)
    }

    fn symbol_node(&self, i: usize, kind: &'static str, color: u32, radius: f32) -> Node {
        let s = &self.symbols[i];
        Node::new(i.to_string(), s.name.clone(), kind)
            .color(rgba(color))
            .size(radius)
            .property("位置", s.location())
    }

    pub(super) fn neighborhood(&self, i: usize) -> GraphData {
        let links = &self.calls[i];
        let mut ids = BTreeSet::from([i]);
        let mut edges = Vec::new();
        let mut incoming: Vec<_> = links.incoming.iter().collect();
        let mut outgoing: Vec<_> = links
            .outgoing
            .iter()
            .filter(|(target, _)| **target != i)
            .collect();
        incoming.sort_by_key(|(node, weight)| (std::cmp::Reverse(**weight), **node));
        outgoing.sort_by_key(|(node, weight)| (std::cmp::Reverse(**weight), **node));
        for (&a, &weight) in incoming.into_iter().take(NEIGHBOR_LIMIT) {
            ids.insert(a);
            edges.push(Edge::new(a.to_string(), i.to_string(), weight.to_string()));
        }
        for (&b, &weight) in outgoing.into_iter().take(NEIGHBOR_LIMIT) {
            ids.insert(b);
            edges.push(Edge::new(i.to_string(), b.to_string(), weight.to_string()));
        }
        let nodes = ids
            .into_iter()
            .map(|n| {
                if n == i {
                    self.symbol_node(n, "起点", FOCUS, 16.)
                } else if links.incoming.contains_key(&n) {
                    self.symbol_node(n, "调用者", IN, 10.)
                } else {
                    self.symbol_node(n, "被调用者", OUT, 10.)
                }
            })
            .collect();
        GraphData::new(nodes, edges)
    }

    pub(super) fn impact_map(&self, i: usize, detail: &Detail) -> GraphData {
        let mut nodes = vec![self.symbol_node(i, "变更", CHANGE, 16.)];
        let mut edges = Vec::new();
        for (label, n) in &detail.affected {
            if *n == i {
                continue;
            }
            let test = label == "关联测试" || self.symbols[*n].test;
            nodes.push(if test {
                self.symbol_node(*n, "关联测试", TEST, 10.)
            } else {
                self.symbol_node(*n, "受影响", AFFECTED, 11.)
            });
            let parent = detail.via.get(n).copied().unwrap_or(i);
            edges.push(Edge::new(n.to_string(), parent.to_string(), label.clone()));
        }
        GraphData::new(nodes, edges)
    }
}

impl Studio {
    pub(in crate::studio) fn new_network(
        dark: bool,
        cx: &mut Context<Self>,
    ) -> Entity<NetworkGraph> {
        let network = cx.new(|cx| {
            let mut graph = NetworkGraph::new(cx)
                .with_colors(colors(Palette { dark }, cx))
                .with_palette(gpui_graph::Palette(
                    [
                        FOCUS, 0x7875caff, 0x528bc7ff, 0xd69753ff, 0xb66c93ff, 0x49a888ff,
                        0x5496b4ff,
                    ]
                    .map(|c| rgba(c).into())
                    .to_vec(),
                ))
                .edge_labels(false)
                .group_hulls(false)
                .sticky_drag(true);
            graph.set_focus_dimming(false, cx);
            graph
        });
        cx.subscribe(&network, |this, _, event: &NetworkGraphEvent, cx| {
            let (node, activate) = match event {
                NetworkGraphEvent::SelectionChanged(Selection::Node(n)) => (n, false),
                NetworkGraphEvent::NodeActivated(n) => (n, true),
                NetworkGraphEvent::SelectionChanged(Selection::Group(_)) => {
                    if this.graph.view == View::Architecture {
                        this.graph.architecture_section = architecture::Section::Community;
                    }
                    cx.notify();
                    return;
                }
                NetworkGraphEvent::GroupToggled { .. } | NetworkGraphEvent::SelectionChanged(_) => {
                    cx.notify();
                    return;
                }
                _ => return,
            };
            let Ok(i) = node.id.parse::<usize>() else {
                return;
            };
            let g = &mut this.graph;
            let Some(d) = &g.data else { return };
            match g.view {
                View::Architecture => {
                    if i >= d.modules.len() {
                        return;
                    }
                    g.selected = Some(i);
                    g.architecture_section = architecture::Section::Community;
                }
                View::Explore => {
                    if i >= d.symbols.len() {
                        return;
                    }
                    if activate && !g.navigation.has_route() {
                        let more = d.neighborhood(i);
                        this.network
                            .update(cx, |net, cx| net.merge(more, Some(&node.id), cx));
                    }
                    if g.selected != Some(i) {
                        g.selected = Some(i);
                        this.read_graph_detail(i, cx);
                    }
                }
                View::Impact => {
                    if i >= d.symbols.len() {
                        return;
                    }
                    if activate {
                        g.scope = None;
                        this.select_graph(View::Explore, i, cx);
                    } else {
                        g.inspected = Some(i)
                    }
                }
            }
            cx.notify();
        })
        .detach();
        network
    }

    pub(in crate::studio) fn update_graph_colors(&self, cx: &mut Context<Self>) {
        self.network.update(cx, |net, cx| {
            net.set_colors(Some(colors(self.palette(), cx)), cx)
        });
    }

    pub(super) fn draw_network(&self, data: GraphData, selected: usize, cx: &mut Context<Self>) {
        let overview = self.graph.view == View::Architecture;
        self.network.update(cx, |net, cx| {
            let config = ForceConfig::default()
                .with_link_distance(if overview { 155. } else { 116. })
                .with_gravity(if overview { 0.08 } else { 0.04 })
                .with_charge(if overview { -80. } else { -220. })
                .with_collide_padding(if overview { 31. } else { 18. })
                .with_settle_ticks(135, 0.001);
            net.set_force_config(config, cx);
            net.set_group_hulls(overview, cx);
            net.set_color_by(
                if overview {
                    gpui_graph::ColorBy::Group
                } else {
                    gpui_graph::ColorBy::Category
                },
                cx,
            );
            net.set_edge_labels(
                self.graph.view == View::Impact && data.edges.len() < 12
                    || self.graph.view == View::Explore && self.graph.navigation.has_route(),
                cx,
            );
            let aggregate = overview && data.nodes.len() > 36;
            net.set_data(data, cx);
            if overview && let Some(graph) = &self.graph.data {
                for community in &graph.architecture_analysis.communities {
                    if !graph.isolated(community.hub) {
                        net.set_group_label(
                            &community.id,
                            graph.community_label(community.hub),
                            cx,
                        );
                    }
                }
            }
            if aggregate {
                net.collapse_all_groups(cx);
            }
            net.select_node(Some(&selected.to_string()), false, cx);
        });
    }

    pub(super) fn network_panel(&self, p: Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let net = self.network.read(cx);
        let grouped =
            self.graph.view == View::Architecture && net.groups().iter().any(|g| g.collapsed);
        let count = muted(
            if self.graph.view == View::Architecture {
                format!("{} 目录 · {} 聚合组", net.node_count(), net.groups().len())
            } else {
                format!("{} 节点   /   {} 连线", net.node_count(), net.edge_count())
            },
            p,
        )
        .flex_1();
        let mut bar = h(2.)
            .bg(p.read())
            .border_1()
            .border_color(p.line())
            .p(px(3.))
            .rounded(px(11.));
        if self.graph.view == View::Architecture {
            bar = bar.child(
                Button::new("network-fold")
                    .ghost()
                    .label(if grouped {
                        "全部展开"
                    } else {
                        "聚合社区"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.network.update(cx, |net, cx| {
                            if grouped {
                                net.expand_all_groups(cx)
                            } else {
                                net.collapse_all_groups(cx)
                            }
                            net.fit_view(cx);
                        });
                        cx.notify();
                    })),
            );
        }
        for (idx, label) in ["−", "＋", "适配"].into_iter().enumerate() {
            bar = bar.child(
                Button::new(("network-zoom", idx))
                    .ghost()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.network.update(cx, |net, cx| match idx {
                            0 => net.zoom_by(0.8, cx),
                            1 => net.zoom_by(1.25, cx),
                            _ => net.fit_view(cx),
                        });
                    })),
            );
        }
        let mut legend = h(7.);
        let keys: &[(u32, &str)] = match self.graph.view {
            View::Architecture => &[],
            View::Explore if self.graph.navigation.has_route() => &[
                (navigation::PATH_START, "起点"),
                (navigation::PATH_STEP, "中间节点"),
                (navigation::PATH_END, "终点"),
            ],
            View::Explore => &[(FOCUS, "起点"), (IN, "调用者"), (OUT, "被调用者")],
            View::Impact => &[(CHANGE, "变更"), (AFFECTED, "受影响"), (TEST, "关联测试")],
        };
        for &(color, label) in keys {
            legend = legend
                .child(div().size(px(9.)).rounded_full().bg(rgba(color)))
                .child(muted(label, p));
        }
        let mut footer = h(8.).px(px(6.)).pb(px(10.));
        if self.graph.view == View::Architecture {
            footer = footer.child(count);
        } else {
            footer = footer.child(legend.flex_1());
        }
        v(0.)
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(self.network.clone()),
            )
            .child(footer.child(bar))
    }
}
