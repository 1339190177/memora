//! Only installed on a full --code connection. Agent reads always exclude
//! pending model output. Model selection, review and file exports stay local.
use super::{Parameters, Reply, Server, guidance, now, tool, tool_router};
use crate::runtime::evidence::{
    Algorithm, Direction, Filters, PathRequest, QueryRequest, Strategy,
};
use anyhow::bail;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::to_value;

pub(super) const READ_TOOLS: &[&str] = &[
    "graph.query",
    "graph.path",
    "graph.chain",
    "graph.communities",
];

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
struct Query {
    /// A question or label. Omit when giving seeds.
    query: Option<String>,
    /// Up to 12 exact entity IDs, paths, labels or path::symbol names.
    #[serde(default)]
    seeds: Vec<String>,
    /// bfs (default) or dfs.
    strategy: Option<String>,
    /// Expand highly connected intermediate nodes as well as explicit seeds.
    #[serde(default)]
    expand_hubs: bool,
    /// both (default), out or in.
    direction: Option<String>,
    /// Default 3, maximum 12.
    depth: Option<usize>,
    /// Only traverse these relations, e.g. REFERENCES, CALLS, WRITES.
    #[serde(default)]
    relations: Vec<String>,
    min_confidence: Option<f64>,
    /// Node limit, default 24.
    limit: Option<usize>,
    /// Compact JSON bytes, default 16384.
    budget: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
struct Path {
    /// Exact entity ID, unique label, file path, path#heading or path::symbol.
    source: String,
    /// Exact entity ID or unambiguous name.
    target: String,
    /// out (default), in or both for an undirected view.
    direction: Option<String>,
    /// Default 8, maximum 32.
    depth: Option<usize>,
    #[serde(default)]
    relations: Vec<String>,
    min_confidence: Option<f64>,
    /// Prefer strong evidence over a shorter weak path.
    #[serde(default)]
    weighted: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
struct Chain {
    source: String,
    target: String,
    /// Default 12, maximum 32.
    depth: Option<usize>,
    min_confidence: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = guidance::optional_inputs)]
struct Communities {
    /// leiden (default) or louvain.
    algorithm: Option<String>,
    resolution: Option<f64>,
    min_confidence: Option<f64>,
    /// Return up to 20 leading communities and bridges.
    limit: Option<usize>,
}

#[tool_router(router = graph_router, vis = "pub(super)")]
impl Server {
    #[tool(
        name = "graph.build",
        annotations(read_only_hint = false),
        description = "Refresh tracked Markdown and Tree-sitter evidence. Report entity and relation counts, unresolved calls and ambiguous citations. Does not run a model."
    )]
    fn graph_build(&self) -> Reply {
        self.call(|db| Ok(to_value(db.evidence_graph(false, now())?.report())?))
    }

    #[tool(
        name = "graph.query",
        annotations(read_only_hint = true),
        description = "Explore multi-hop evidence across Markdown, implementations, tests and data. Start BFS or DFS from a question or seed IDs. Returns a subgraph with source locations. 多跳查询文档与代码。"
    )]
    fn graph_query(&self, Parameters(p): Parameters<Query>) -> Reply {
        self.call(|db| {
            let request = QueryRequest {
                query: p.query.unwrap_or_default(),
                seeds: p.seeds,
                expand_hubs: p.expand_hubs,
                strategy: match p.strategy.as_deref().unwrap_or("bfs") {
                    "bfs" => Strategy::Bfs,
                    "dfs" => Strategy::Dfs,
                    _ => bail!("expected bfs or dfs"),
                },
                filters: Filters {
                    direction: Direction::parse(p.direction.as_deref().unwrap_or("both"))?,
                    depth: p.depth.unwrap_or(3),
                    relations: p.relations,
                    min_confidence: p.min_confidence.unwrap_or(0.0),
                },
                limit: p.limit.unwrap_or(24),
                budget: p.budget.unwrap_or(16384),
            };
            Ok(to_value(db.evidence_graph(false, now())?.query(&request)?)?)
        })
    }

    #[tool(
        name = "graph.path",
        annotations(read_only_hint = true),
        description = "Find a shortest or confidence-weighted evidence path between two entities in the working tree. Trace Markdown to implementations and data with direction and line numbers. 文档到代码的最短路径。"
    )]
    fn graph_path(&self, Parameters(p): Parameters<Path>) -> Reply {
        self.call(|db| {
            let request = PathRequest {
                source: p.source,
                target: p.target,
                weighted: p.weighted,
                filters: Filters {
                    direction: Direction::parse(p.direction.as_deref().unwrap_or("out"))?,
                    depth: p.depth.unwrap_or(8),
                    relations: p.relations,
                    min_confidence: p.min_confidence.unwrap_or(0.0),
                },
            };
            Ok(to_value(db.evidence_graph(false, now())?.path(&request)?)?)
        })
    }

    #[tool(
        name = "graph.chain",
        annotations(read_only_hint = true),
        description = "Trace a directed call chain from caller to callee using only resolved CALLS and ASYNC_CALLS. Use symbol IDs or path::symbol for ambiguous names. 函数调用链。"
    )]
    fn graph_chain(&self, Parameters(p): Parameters<Chain>) -> Reply {
        self.call(|db| {
            Ok(to_value(db.evidence_graph(false, now())?.chain(
                &p.source,
                &p.target,
                p.depth.unwrap_or(12),
                p.min_confidence.unwrap_or(0.0),
            )?)?)
        })
    }

    #[tool(
        name = "graph.communities",
        annotations(read_only_hint = true),
        description = "Community detection with Leiden or Louvain. Find hubs and cross-community links across documents and code. 社区发现和跨模块关联。"
    )]
    fn graph_communities(&self, Parameters(p): Parameters<Communities>) -> Reply {
        self.call(|db| {
            let algorithm = match p.algorithm.as_deref().unwrap_or("leiden") {
                "leiden" => Algorithm::Leiden,
                "louvain" => Algorithm::Louvain,
                _ => bail!("expected leiden or louvain"),
            };
            Ok(to_value(db.evidence_graph(false, now())?.communities(
                algorithm,
                p.resolution.unwrap_or(1.0),
                p.min_confidence.unwrap_or(0.0),
                p.limit.unwrap_or(5).min(20),
                false,
            )?)?)
        })
    }
}
