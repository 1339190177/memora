//! Cross-check resolved call links against AST call sites in the same Git tree.
//! A candidate is evidence of a call expression without a graph link, not proof
//! of a dependency on a particular same-named definition.
use super::*;
use memora_code::{GitRepo, RevisionGraph};

const DISPLAY_LIMIT: usize = 20;

#[derive(Clone, Debug)]
struct Candidate {
    caller: usize,
    line: usize,
    name: String,
    receiver: String,
}

#[derive(Default)]
pub(super) struct Index {
    candidates: Vec<Candidate>,
    by_name: HashMap<String, Vec<usize>>,
    by_caller: HashMap<usize, Vec<usize>>,
}

impl Index {
    fn build(graph: &Graph, repo: &GitRepo) -> anyhow::Result<Self> {
        let raw = {
            let service = graph
                .service
                .lock()
                .map_err(|_| anyhow::anyhow!("索引不可用"))?;
            RevisionGraph::load_unresolved_cached(
                repo,
                &graph.rev,
                Some(service.connection()),
                Some(&graph.import_files),
            )?
        };
        let connected: HashSet<_> = graph
            .relation_sites
            .iter()
            .flat_map(|(&(caller, _), sites)| {
                sites
                    .iter()
                    .filter_map(move |site| site.is_call().then_some((caller, site.line?)))
            })
            .collect();
        let mut index = Self::default();
        for call in raw.relations {
            if call.kind != "CALLS" || call.call_name.is_empty() {
                continue;
            }
            let Some(&caller) = graph.ids.get(&call.from_id) else {
                continue;
            };
            // The snapshot exports line locations but not the original receiver
            // or spelling. A linked alias or nested call on the same line is
            // enough to make comparison ambiguous. Only report call expressions
            // on lines with no linked calls, without guessing their targets.
            if connected.contains(&(caller, call.line)) {
                continue;
            }
            index.candidates.push(Candidate {
                caller,
                line: call.line,
                name: call.call_name,
                receiver: call.call_receiver,
            });
        }
        index.candidates.sort_by(|a, b| {
            (
                &graph.symbols[a.caller].path,
                a.line,
                &a.name,
                &a.receiver,
                a.caller,
            )
                .cmp(&(
                    &graph.symbols[b.caller].path,
                    b.line,
                    &b.name,
                    &b.receiver,
                    b.caller,
                ))
        });
        index.candidates.dedup_by(|a, b| {
            a.caller == b.caller && a.line == b.line && a.name == b.name && a.receiver == b.receiver
        });
        for (id, call) in index.candidates.iter().enumerate() {
            index.by_name.entry(call.name.clone()).or_default().push(id);
            index.by_caller.entry(call.caller).or_default().push(id);
        }
        Ok(index)
    }
}

pub(super) struct Evidence {
    call: Candidate,
    text: String,
}

#[derive(Default)]
pub(super) struct Candidates {
    pub(super) total: usize,
    pub(super) evidence: Vec<Evidence>,
}

pub(super) struct Report {
    pub(super) incoming: Candidates,
    pub(super) outgoing: Candidates,
}

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    Loading,
    Ready(Report),
    Failed(String),
}

impl Graph {
    pub(super) fn call_gaps(&self, symbol: usize) -> anyhow::Result<Report> {
        let repo = GitRepo::open(&self.root)?;
        let (incoming, outgoing) = {
            let mut cached = self
                .gap_index
                .lock()
                .map_err(|_| anyhow::anyhow!("调用索引不可用"))?;
            if cached.is_none() {
                *cached = Some(Index::build(self, &repo)?);
            }
            let index = cached.as_ref().expect("initialized");
            let pick = |ids: Option<&Vec<usize>>| {
                let ids = ids.map(Vec::as_slice).unwrap_or_default();
                (
                    ids.len(),
                    ids.iter()
                        .take(DISPLAY_LIMIT)
                        .map(|&id| index.candidates[id].clone())
                        .collect::<Vec<_>>(),
                )
            };
            (
                pick(index.by_name.get(&self.symbols[symbol].short_name)),
                pick(index.by_caller.get(&symbol)),
            )
        };
        let paths: Vec<_> = incoming
            .1
            .iter()
            .chain(&outgoing.1)
            .map(|call| self.symbols[call.caller].path.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let blobs = repo.blobs(&self.rev, &paths)?;
        let evidence = |(total, calls): (usize, Vec<Candidate>)| Candidates {
            total,
            evidence: calls
                .into_iter()
                .map(|call| {
                    let text = blobs
                        .get(&self.symbols[call.caller].path)
                        .and_then(|source| source.lines().nth(call.line.saturating_sub(1)))
                        .unwrap_or_default()
                        .trim()
                        .chars()
                        .take(220)
                        .collect();
                    Evidence { call, text }
                })
                .collect(),
        };
        Ok(Report {
            incoming: evidence(incoming),
            outgoing: evidence(outgoing),
        })
    }
}

impl Studio {
    fn check_call_gaps(&mut self, symbol: usize, cx: &mut Context<Self>) {
        let g = &mut self.graph;
        let Some(data) = g.data.clone() else { return };
        if matches!(g.gaps, State::Loading) {
            return;
        }
        g.gaps = State::Loading;
        let key = (g.generation, g.request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker = data.clone();
            let result = cx
                .background_executor()
                .spawn(async move { worker.call_gaps(symbol) })
                .await;
            this.update(cx, |this, cx| {
                let g = &mut this.graph;
                if (g.generation, g.request) == key
                    && g.view == View::Explore
                    && g.selected == Some(symbol)
                    && g.data.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data))
                {
                    g.gaps = match result {
                        Ok(report) => State::Ready(report),
                        Err(error) => State::Failed(error.to_string()),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn gaps_panel(
        &self,
        d: &Graph,
        i: usize,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let panel = v(6.)
            .child(heading("调用证据核对", 14., p))
            .child(muted(
                "核对同一提交的 AST 调用，只列出整行缺少已连接调用关系的位置。",
                p,
            ))
            .child(
                button(
                    "graph-check-gaps",
                    if matches!(self.graph.gaps, State::Loading) {
                        "正在核对…"
                    } else {
                        "核对调用缺口"
                    },
                    Btn::Secondary,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.check_call_gaps(i, cx))),
            );
        match &self.graph.gaps {
            State::Ready(report) => {
                let mut panel = panel.child(muted(
                    "同名调用可能指向其他定义，未连接调用也可能属于外部库。以下候选需核验。",
                    p,
                ));
                for (section, title, group) in [
                    (0, "同名调用候选", &report.incoming),
                    (1, "此符号内未连接的调用", &report.outgoing),
                ] {
                    panel = panel.child(heading(format!("{title} · {}", group.total), 13., p));
                    for (id, item) in group.evidence.iter().enumerate() {
                        let caller = item.call.caller;
                        let source = &d.symbols[caller];
                        let path = source.path.clone();
                        let line = item.call.line;
                        let label = if item.call.receiver.is_empty() {
                            item.call.name.clone()
                        } else {
                            format!("{}.{}", item.call.receiver, item.call.name)
                        };
                        panel = panel.child(
                            v(3.)
                                .id(("gap", section * DISPLAY_LIMIT + id))
                                .cursor_pointer()
                                .rounded(px(5.))
                                .p(px(5.))
                                .hover(move |s| s.bg(p.hover()))
                                .child(heading(label, 12., p))
                                .child(
                                    muted(format!("{}:{}", source.path, item.call.line), p)
                                        .text_size(px(11.)),
                                )
                                .child(muted(&item.text, p).text_size(px(12.)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.show_graph_site(caller, path.clone(), line, cx);
                                })),
                        );
                    }
                    if group.total > group.evidence.len() {
                        panel =
                            panel.child(muted(format!("展示前 {} 项", group.evidence.len()), p));
                    }
                }
                panel
            }
            State::Failed(error) => panel.child(muted(error, p)),
            _ => panel,
        }
    }
}
