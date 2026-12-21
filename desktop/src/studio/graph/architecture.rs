//! Architecture overview derived from the committed Code Graph's directory projection.
use super::*;
use gpui_kit::{Div, Stateful};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    #[default]
    Community,
    Hubs,
    Cycles,
}

const ISOLATES: &str = "无跨目录连接";

impl Graph {
    pub(super) fn community_label(&self, module_index: usize) -> String {
        let community = &self.architecture_analysis.communities
            [self.architecture_analysis.community_of[module_index]];
        format!("社区 · {}", self.modules[community.hub])
    }

    pub(super) fn isolated(&self, i: usize) -> bool {
        self.dependencies[i].incoming.is_empty() && self.dependencies[i].outgoing.is_empty()
    }

    pub(super) fn architecture_group_label(&self, i: usize) -> String {
        if self.isolated(i) {
            ISOLATES.to_owned()
        } else {
            self.community_label(i)
        }
    }

    pub(super) fn architecture_group(&self, i: usize) -> String {
        if self.isolated(i) {
            ISOLATES.to_owned()
        } else {
            self.architecture_analysis.communities[self.architecture_analysis.community_of[i]]
                .id
                .clone()
        }
    }
}

impl Studio {
    fn architecture_directory_row(
        &self,
        id: String,
        index: usize,
        title: &str,
        trailing: Option<String>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = div()
            .flex_1()
            .min_w(px(0.))
            .text_size(px(13.))
            .text_color(p.text())
            .child(title.to_owned());
        let mut row = h(6.)
            .id(id)
            .rounded(px(5.))
            .px(px(4.))
            .py(px(3.))
            .child(label)
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover()));
        if let Some(trailing) = trailing {
            row = row.child(muted(trailing, p));
        }
        row.on_click(
            cx.listener(move |this, _, _, cx| this.select_graph(View::Architecture, index, cx)),
        )
    }

    pub(super) fn architecture_inspector(
        &self,
        d: &Graph,
        i: usize,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let analysis = &d.architecture_analysis;
        let community_selection = {
            let network = self.network.read(cx);
            let group = match network.selection() {
                gpui_graph::Selection::Group(group) => Some(group),
                gpui_graph::Selection::Node(node) => node
                    .group
                    .and_then(|id| network.group(&id))
                    .filter(|group| group.collapsed),
                _ => None,
            };
            group.map(|group| {
                network
                    .group_members(&group.id)
                    .into_iter()
                    .filter_map(|node| node.id.parse::<usize>().ok())
                    .collect::<Vec<_>>()
            })
        };
        let selected = community_selection
            .as_ref()
            .and_then(|members| members.first())
            .copied()
            .unwrap_or(i);
        let community = &analysis.communities[analysis.community_of[selected]];
        let mut info = v(12.)
            .pr(px(14.))
            .pl(px(4.))
            .py(px(16.))
            .child(heading("架构概览", 16., p))
            .child(muted(
                format!(
                    "{} 个社区 · {} 个目录（{} 个无跨目录连接）",
                    analysis.communities.len(),
                    d.modules.len(),
                    (0..d.modules.len()).filter(|&i| d.isolated(i)).count(),
                ),
                p,
            ))
            .child(muted(
                "基于 HEAD 的调用与导入关系。目录节点大小表示邻居数，聚合节点数字表示目录数。",
                p,
            ))
            .child(div().h(px(1.)).bg(p.line()));

        let mut tabs = h(5.).flex_wrap();
        for (section, title) in [
            (Section::Community, "社区"),
            (Section::Hubs, "核心节点"),
            (Section::Cycles, "循环依赖"),
        ] {
            tabs = tabs.child(
                button(
                    match section {
                        Section::Community => "architecture-community",
                        Section::Hubs => "architecture-hubs",
                        Section::Cycles => "architecture-cycles",
                    },
                    title,
                    if self.graph.architecture_section == section {
                        Btn::Primary
                    } else {
                        Btn::Secondary
                    },
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.graph.architecture_section = section;
                    cx.notify();
                })),
            );
        }
        info = info.child(tabs);
        match self.graph.architecture_section {
            Section::Community => {
                if let Some(members) = &community_selection
                    && d.isolated(selected)
                {
                    info = info.child(heading(ISOLATES, 15., p)).child(muted(
                        format!("{} 个独立目录，每个目录是一个独立社区。", members.len()),
                        p,
                    ));
                    for &member in members {
                        info = info.child(self.architecture_directory_row(
                            format!("isolated-{member}"),
                            member,
                            &d.modules[member],
                            None,
                            p,
                            cx,
                        ));
                    }
                    return info;
                }
                if community_selection.is_none() {
                    let name = d.modules[i].clone();
                    let links = &d.dependencies[i];
                    info = info
                        .child(muted("目录详情", p))
                        .child(heading(name.clone(), 16., p))
                        .child(muted(
                            format!(
                                "{} 个依赖目录 · {} 个被依赖目录",
                                links.outgoing.len(),
                                links.incoming.len()
                            ),
                            p,
                        ))
                        .child(
                            button("graph-drill", "探索符号 →", Btn::Secondary, p).on_click(
                                cx.listener(move |this, _, w, cx| {
                                    this.switch_graph(View::Explore, Some(name.clone()), w, cx)
                                }),
                            ),
                        );
                }
                info = info
                    .child(heading(d.community_label(selected), 15., p))
                    .child(muted(
                        format!(
                            "{} 个目录 · {} 条内部关系 · {} 条边界关系",
                            community.members.len(),
                            community.internal_weight,
                            community.external_weight
                        ),
                        p,
                    ));
                for &member in &community.members {
                    info = info.child(self.architecture_directory_row(
                        format!("community-member-{member}"),
                        member,
                        &d.modules[member],
                        match (
                            community_selection.is_none() && member == i,
                            member == community.hub,
                        ) {
                            (true, true) => Some("当前 · 核心".into()),
                            (true, false) => Some("当前".into()),
                            (false, true) => Some("核心".into()),
                            (false, false) => None,
                        },
                        p,
                        cx,
                    ));
                }

                if community_selection.is_none() {
                    info = info.child(div().h(px(1.)).bg(p.line()));
                    let links = &d.dependencies[i];
                    for (title, items) in [
                        ("依赖此目录", &links.incoming),
                        ("此目录依赖", &links.outgoing),
                    ] {
                        info = info.child(heading(format!("{title} · {}", items.len()), 14., p));
                        let mut ordered: Vec<_> = items.iter().collect();
                        ordered
                            .sort_by_key(|(index, weight)| (std::cmp::Reverse(**weight), **index));
                        for (&neighbor, weight) in ordered {
                            info = info.child(self.architecture_directory_row(
                                format!("{title}-{neighbor}"),
                                neighbor,
                                &d.modules[neighbor],
                                Some(weight.to_string()),
                                p,
                                cx,
                            ));
                        }
                    }
                }
            }
            Section::Hubs => {
                info = info.child(div().h(px(1.)).bg(p.line())).child(heading(
                    format!("核心目录 · 前 {}", analysis.hubs.len().min(6)),
                    15.,
                    p,
                ));
                if analysis.hubs.is_empty() {
                    info = info.child(muted("没有跨目录连接", p));
                }
                for &hub in analysis.hubs.iter().take(6) {
                    info = info.child(self.architecture_directory_row(
                        format!("architecture-hub-{hub}"),
                        hub,
                        &d.modules[hub],
                        Some(format!(
                            "{} 邻居",
                            analysis::degree(&d.dependencies[hub], hub, |_| true).0
                        )),
                        p,
                        cx,
                    ));
                }
                info = info.child(heading(
                    format!("核心符号 · 前 {}", d.symbol_hubs.len().min(6)),
                    15.,
                    p,
                ));
                if d.symbol_hubs.is_empty() {
                    info = info.child(muted("没有已解析的符号调用关系", p));
                }
                for &hub in d.symbol_hubs.iter().take(6) {
                    let s = &d.symbols[hub];
                    info = info.child(
                        h(6.)
                            .id(("symbol-hub", hub))
                            .rounded(px(5.))
                            .px(px(4.))
                            .py(px(3.))
                            .child(
                                v(2.)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(p.text())
                                            .child(s.name.clone()),
                                    )
                                    .child(
                                        muted(
                                            if s.test {
                                                format!("测试 · {}", s.location())
                                            } else {
                                                s.location()
                                            },
                                            p,
                                        )
                                        .text_size(px(11.)),
                                    ),
                            )
                            .child(muted(
                                format!(
                                    "{} 邻居",
                                    analysis::degree(&d.calls[hub], hub, |_| true).0
                                ),
                                p,
                            ))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover()))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.switch_graph(View::Explore, None, w, cx);
                                this.select_graph(View::Explore, hub, cx);
                            })),
                    );
                }
            }
            Section::Cycles => {
                info = info
                    .child(muted(
                        format!(
                            "{} 个目录依赖环组 · {} 个文件导入环组",
                            analysis.cycles.len(),
                            d.import_cycles.len()
                        ),
                        p,
                    ))
                    .child(div().h(px(1.)).bg(p.line()))
                    .child(heading(
                        format!("目录依赖环组 · {}", analysis.cycles.len()),
                        15.,
                        p,
                    ))
                    .child(muted("每组展示一条调用 / 导入方向的闭合路径。", p));
                if analysis.cycles.is_empty() {
                    info = info.child(muted("未发现目录依赖环", p));
                }
                for (cycle_index, cycle) in analysis.cycles.iter().enumerate() {
                    let mut card = v(3.)
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line())
                        .p(px(7.))
                        .child(heading(
                            format!("{} 个关联目录", cycle.members.len()),
                            13.,
                            p,
                        ));
                    for (step, &module) in cycle.path.iter().enumerate() {
                        let label = if step == 0 {
                            d.modules[module].clone()
                        } else {
                            format!("↓ {}", d.modules[module])
                        };
                        card = card.child(self.architecture_directory_row(
                            format!("directory-cycle-{cycle_index}-{step}"),
                            module,
                            &label,
                            None,
                            p,
                            cx,
                        ));
                    }
                    info = info.child(card);
                }

                info = info
                    .child(heading(
                        format!("文件导入环组 · {}", d.import_cycles.len()),
                        15.,
                        p,
                    ))
                    .child(muted("由文件级 IMPORTS 边构成的闭合路径。", p));
                if d.import_cycles.is_empty() {
                    info = info.child(muted("未发现文件导入环", p));
                }
                for (cycle_index, cycle) in d.import_cycles.iter().enumerate() {
                    let mut card = v(3.)
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.line())
                        .p(px(7.))
                        .child(heading(
                            format!("{} 个关联文件", cycle.members.len()),
                            13.,
                            p,
                        ));
                    for (step, &file) in cycle.path.iter().enumerate() {
                        let path = &d.import_files[file];
                        let label = if step == 0 {
                            path.clone()
                        } else {
                            format!("↓ {path}")
                        };
                        if let Ok(directory) =
                            d.modules.binary_search_by(|m| m.as_str().cmp(module(path)))
                        {
                            card = card.child(self.architecture_directory_row(
                                format!("file-cycle-{cycle_index}-{step}"),
                                directory,
                                &label,
                                None,
                                p,
                                cx,
                            ));
                        } else {
                            card = card.child(muted(label, p));
                        }
                    }
                    info = info.child(card);
                }
            }
        }
        info
    }
}
