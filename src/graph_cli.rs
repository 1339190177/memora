//! Evidence graph CLI. Resolution and search are shared with the MCP server.
use super::{output, write_graph_artifact};
use anyhow::Result;
use memora::{MemoraService, knowledge::ReviewAction, runtime::evidence::*};
use std::path::PathBuf;

#[derive(Clone, Copy, clap::ValueEnum, Default)]
pub(super) enum Format {
    #[default]
    Memora,
    Graphify,
}

impl Format {
    fn write(self, graph: &Graph, path: Option<&std::path::Path>) -> Result<()> {
        write_graph_artifact(path, |writer| match self {
            Self::Memora => graph.export(writer),
            Self::Graphify => graph.export_graphify(writer),
        })
    }
}

#[derive(clap::Args)]
pub(super) struct FilterArgs {
    /// Only traverse these edge types, e.g. REFERENCES,CALLS,WRITES.
    #[arg(long = "relation", alias = "edge-kind", value_delimiter = ',')]
    relations: Vec<String>,
    /// Filter individual edges before searching.
    #[arg(long, default_value_t = 0.0)]
    min_confidence: f64,
    /// Also traverse pending model proposals. Never includes rejected or stale proposals.
    #[arg(long)]
    candidates: bool,
}

impl FilterArgs {
    fn filters(self, direction: &str, depth: usize) -> Result<Filters> {
        Ok(Filters {
            direction: Direction::parse(direction)?,
            depth,
            min_confidence: self.min_confidence,
            relations: self.relations,
        })
    }
}

#[derive(clap::Args)]
pub(super) struct View {
    /// Save an interactive, self-contained HTML view of this result.
    #[arg(long, value_name = "FILE")]
    html: Option<PathBuf>,
    /// Embed bounded, verified source lines in the local HTML file.
    #[arg(long, requires = "html")]
    with_source: bool,
}

impl View {
    fn save<'a>(
        self,
        graph: &'a Graph,
        report: &impl serde::Serialize,
        sites: impl Iterator<Item = &'a Evidence>,
    ) -> Result<()> {
        let Some(path) = self.html.as_deref() else {
            return Ok(());
        };
        let lines = if self.with_source {
            Some(graph.source_lines(sites)?)
        } else {
            None
        };
        // Data is never executable, even if a label contains a closing script
        // tag. Insert it last so template markers in source stay literal.
        let data = serde_json::to_string(&serde_json::json!({"report":report,"lines":lines}))?
            .replace('<', "\\u003c");
        let page = include_str!("../web/evidence.html")
            .replace("<!--LOGO-->", include_str!("../web/memora.svg"))
            .replace("/*CSS*/", include_str!("../web/evidence.css"))
            .replace("/*JS*/", include_str!("../web/evidence.js"))
            .replace("<!--DATA-->", &data);
        write_graph_artifact(Some(path), |writer| Ok(writer.write_all(page.as_bytes())?))
    }
}

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Refresh tracked Tree-sitter and Markdown evidence. No model is used by default.
    Build {
        /// Write a directed node-link JSON snapshot to this file.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Choose the snapshot schema (default memora).
        #[arg(long, value_enum, requires = "output")]
        format: Option<Format>,
        /// Propose semantic relations using a trusted loopback chat server.
        #[arg(long)]
        llm_port: Option<u16>,
        #[arg(long, requires = "llm_port")]
        model: Option<String>,
        /// Restrict model input to one relative file or directory.
        #[arg(long, requires = "llm_port")]
        scope: Option<String>,
        /// Maximum number of model calls (1..256, default 5).
        #[arg(long, requires = "llm_port")]
        limit: Option<usize>,
        /// Ask the local model again even for previously processed Markdown chunks.
        #[arg(long, requires = "llm_port")]
        refresh_model: bool,
    },
    /// Explore multi-hop context from a question, exact label or explicit seeds.
    Query {
        #[arg(required_unless_present = "seeds")]
        query: Option<String>,
        /// Repeat with stable IDs, file paths, path::symbol or exact labels.
        #[arg(long = "seed")]
        seeds: Vec<String>,
        #[arg(long, default_value_t = 3, alias = "hops")]
        depth: usize,
        #[arg(long,value_parser=["out","in","both"],default_value="both")]
        direction: String,
        /// Traverse depth-first instead of breadth-first.
        #[arg(long)]
        dfs: bool,
        /// Also expand high-degree intermediate nodes within the budget.
        #[arg(long)]
        expand_hubs: bool,
        #[arg(long, default_value_t = 32)]
        limit: usize,
        /// Compact JSON byte budget.
        #[arg(long, default_value_t = 32768)]
        budget: usize,
        #[command(flatten)]
        filters: FilterArgs,
        #[command(flatten)]
        view: View,
    },
    /// Find a shortest evidence path between two exact IDs, labels or path::symbol endpoints.
    Path {
        source: String,
        target: String,
        #[arg(long, default_value_t = 8, alias = "hops")]
        depth: usize,
        #[arg(long,value_parser=["out","in","both"],default_value="out")]
        direction: String,
        #[arg(long, conflicts_with = "direction")]
        undirected: bool,
        /// Penalize weak evidence, containment and similarity during path search.
        #[arg(long)]
        weighted: bool,
        #[command(flatten)]
        filters: FilterArgs,
        #[command(flatten)]
        view: View,
    },
    /// Follow only directed, resolved CALLS and ASYNC_CALLS between symbols.
    Chain {
        source: String,
        target: String,
        #[arg(long, default_value_t = 12, alias = "hops")]
        depth: usize,
        #[arg(long, default_value_t = 0.0)]
        min_confidence: f64,
        #[command(flatten)]
        view: View,
    },
    /// Discover communities, local hubs and cross-community links.
    Communities {
        #[arg(long,value_parser=["leiden","louvain"],default_value="leiden")]
        algorithm: String,
        #[arg(long, default_value_t = 1.0)]
        resolution: f64,
        #[arg(long, default_value_t = 0.0)]
        min_confidence: f64,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Include every entity ID in each returned community.
        #[arg(long)]
        members: bool,
    },
    /// Export directed node-link JSON, including non-traversable workflow groups.
    Export {
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t)]
        format: Format,
        #[arg(long)]
        candidates: bool,
    },
    /// Inspect live model proposals, source quotes and review states.
    Proposals,
    /// Review a versioned model proposal locally.
    Review { id: String, action: String },
}

pub(super) fn run(service: &MemoraService, cmd: Command, now: i64) -> Result<()> {
    match cmd {
        Command::Build {
            output: dest,
            format,
            llm_port,
            model,
            scope,
            limit,
            refresh_model,
        } => {
            let model_report = llm_port
                .map(|port| {
                    service.graph_infer(
                        &ModelOptions {
                            port,
                            model: model.unwrap_or_default(),
                            scope: scope.unwrap_or_default(),
                            limit: limit.unwrap_or(5),
                            refresh: refresh_model,
                        },
                        now,
                    )
                })
                .transpose()?;
            let graph = service.evidence_graph(false, now)?;
            if let Some(path) = dest.as_deref() {
                format.unwrap_or_default().write(&graph, Some(path))?;
            }
            let mut report = serde_json::to_value(graph.report())?;
            if let Some(summary) = model_report {
                report["model"] = serde_json::to_value(summary)?;
            }
            output(report)
        }
        Command::Export {
            output: dest,
            format,
            candidates,
        } => {
            let graph = service.evidence_graph(candidates, now)?;
            format.write(&graph, dest.as_deref())
        }
        Command::Query {
            query,
            seeds,
            depth,
            direction,
            dfs,
            expand_hubs,
            limit,
            budget,
            filters,
            view,
        } => {
            let graph = service.evidence_graph(filters.candidates, now)?;
            let report = graph.query(&QueryRequest {
                query: query.unwrap_or_default(),
                seeds,
                strategy: if dfs { Strategy::Dfs } else { Strategy::Bfs },
                expand_hubs,
                limit,
                budget,
                filters: filters.filters(&direction, depth)?,
            })?;
            view.save(
                &graph,
                &report,
                report.edges.iter().map(|edge| edge.evidence),
            )?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        Command::Path {
            source,
            target,
            depth,
            direction,
            undirected,
            weighted,
            filters,
            view,
        } => {
            let graph = service.evidence_graph(filters.candidates, now)?;
            let report = graph.path(&PathRequest {
                source,
                target,
                weighted,
                filters: filters.filters(if undirected { "both" } else { &direction }, depth)?,
            })?;
            view.save(
                &graph,
                &report,
                report.edges.iter().map(|s| s.edge.evidence),
            )?;
            output(report)
        }
        Command::Chain {
            source,
            target,
            depth,
            min_confidence,
            view,
        } => {
            let graph = service.evidence_graph(false, now)?;
            let report = graph.chain(&source, &target, depth, min_confidence)?;
            view.save(
                &graph,
                &report,
                report.edges.iter().map(|s| s.edge.evidence),
            )?;
            output(report)
        }
        Command::Communities {
            algorithm,
            resolution,
            min_confidence,
            limit,
            members,
        } => output(service.evidence_graph(false, now)?.communities(
            if algorithm == "leiden" {
                Algorithm::Leiden
            } else {
                Algorithm::Louvain
            },
            resolution,
            min_confidence,
            limit,
            members,
        )?),
        Command::Proposals => output(service.evidence_graph(false, now)?.proposals()),
        Command::Review { id, action } => {
            output(service.graph_review(&id, ReviewAction::parse(&action)?, "local", now)?)
        }
    }
}
