//! Keep split sizes separate from the Git snapshot and the graph simulation.
use super::*;
use gpui_kit::{
    base::ElementExt,
    component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable},
};

#[derive(Default)]
pub(in crate::studio) struct Panels {
    left_hidden: bool,
    right_hidden: bool,
    pub(in crate::studio) focus: bool,
    width: Option<f32>,
    splits: HashMap<(View, bool), Entity<ResizableState>>,
}

impl Panels {
    fn visible(&self) -> (bool, bool) {
        (
            !self.focus && !self.left_hidden,
            !self.focus && !self.right_hidden,
        )
    }

    pub(in crate::studio) fn reveal_search(&mut self) {
        self.focus = false;
        self.left_hidden = false;
    }

    pub(super) fn compact(&self) -> bool {
        self.width.is_some_and(|width| width < 880.)
    }
}

impl Studio {
    pub(super) fn layout_buttons(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let panels = &self.graph_panels;
        let mut tools = h(3.);
        if !panels.focus {
            for (left, hidden, icon, name) in [
                (true, panels.left_hidden, "panel-left", "导航"),
                (false, panels.right_hidden, "panel", "详情"),
            ] {
                tools = tools.child(
                    Button::new(if left { "graph-left" } else { "graph-right" })
                        .ghost()
                        .icon(theme::stroke_icon(icon))
                        .selected(!hidden)
                        .tooltip(format!("{}{name}", if hidden { "显示" } else { "收起" }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let layout = &mut this.graph_panels;
                            if left {
                                layout.left_hidden = !layout.left_hidden
                            } else {
                                layout.right_hidden = !layout.right_hidden
                            }
                            cx.notify();
                        })),
                );
            }
        }
        tools.child(
            Button::new("graph-focus")
                .ghost()
                .icon(theme::stroke_icon(if panels.focus {
                    "restore"
                } else {
                    "focus"
                }))
                .label(if panels.focus {
                    "退出专注"
                } else {
                    "专注"
                })
                .tooltip(if panels.focus {
                    "恢复面板 · Esc"
                } else {
                    "隐藏两侧面板"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.graph_panels.focus = !this.graph_panels.focus;
                    cx.notify();
                })),
        )
    }

    pub(super) fn graph_split(
        &mut self,
        left: gpui_kit::Div,
        inspector: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.graph.view;
        let p = self.palette();
        let compact = self.graph_panels.compact();
        let (show_left, show_right) = self.graph_panels.visible();
        let state = self
            .graph_panels
            .splits
            .entry((mode, compact))
            .or_insert_with(|| cx.new(|_| ResizableState::default()))
            .clone();
        let width = self.graph_panels.width.unwrap_or(1150.);
        let left_width = if compact {
            176.
        } else {
            (width * 0.18).clamp(170., 240.)
        };
        let right_width = width
            * match mode {
                View::Architecture => 0.23,
                View::Explore => 0.35,
                View::Impact => 0.30,
            };
        let group = h_resizable(("graph-split", mode as usize))
            .with_state(&state)
            .child(
                resizable_panel()
                    .visible(show_left)
                    .size(px(left_width))
                    .fixed()
                    .size_range(px(160.)..px((width - 350.).clamp(160., 400.)))
                    .pr(px(10.))
                    .child(left),
            );
        let graph = self.network_panel(p, cx);
        let group = if compact {
            let stack = v_resizable(("graph-stack", mode as usize))
                .child(
                    resizable_panel()
                        .size_range(px(200.)..gpui_kit::Pixels::MAX)
                        .pb(px(if show_right { 8. } else { 0. }))
                        .child(graph),
                )
                .child(
                    resizable_panel()
                        .visible(show_right)
                        .fixed()
                        .size(px(165.))
                        .size_range(px(110.)..px(380.))
                        .pt(px(8.))
                        .child(inspector),
                );
            group.child(
                resizable_panel()
                    .min_w(px(0.))
                    .pl(px(if show_left { 10. } else { 0. }))
                    .child(stack),
            )
        } else {
            group
                .child(
                    resizable_panel()
                        .size_range(px(360.)..gpui_kit::Pixels::MAX)
                        .pl(px(if show_left { 10. } else { 0. }))
                        .pr(px(if show_right { 10. } else { 0. }))
                        .child(graph),
                )
                .child(
                    resizable_panel()
                        .visible(show_right)
                        .fixed()
                        .size(px(right_width))
                        .size_range(px(220.)..px(640.))
                        .pl(px(10.))
                        .child(inspector),
                )
        };
        // Measure this pane, since the chat dock can share the same window.
        let studio = cx.weak_entity();
        div()
            .min_h(px(0.))
            .flex_1()
            .overflow_hidden()
            .child(group)
            .on_prepaint(move |bounds, window, cx| {
                let width = f32::from(bounds.size.width);
                if studio
                    .upgrade()
                    .is_some_and(|s| s.read(cx).graph_panels.width != Some(width))
                {
                    window.defer(cx, move |_, cx| {
                        studio
                            .update(cx, |this, cx| {
                                this.graph_panels.width = Some(width);
                                cx.notify()
                            })
                            .ok();
                    });
                }
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focus_preserves_independent_collapses() {
        for left_hidden in [true, false] {
            for right_hidden in [true, false] {
                let mut panels = Panels {
                    left_hidden,
                    right_hidden,
                    ..Default::default()
                };
                panels.focus = true;
                assert_eq!(panels.visible(), (false, false));
                panels.focus = false;
                assert_eq!(panels.visible(), (!left_hidden, !right_hidden));
                panels.focus = true;
                panels.reveal_search();
                assert_eq!(panels.visible(), (true, !right_hidden));
            }
        }
    }
}
