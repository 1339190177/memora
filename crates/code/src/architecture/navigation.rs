//! Focused committed graph navigation with explicit source sites and coverage.
use crate::{
    CodeIndex, GitRepo, Provenance, RevRelation, SymbolCard, revision_cache,
    revision_navigation::Navigation,
};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};

pub struct PathQuery<'a> {
    pub from: &'a str,
    pub from_file: Option<&'a str>,
    pub to: &'a str,
    pub to_file: Option<&'a str>,
    pub relation: &'a str,
    pub directed: bool,
    pub max_hops: usize,
}

#[derive(Debug, Serialize)]
pub struct GraphPath {
    pub revision: String,
    pub status: &'static str,
    pub relation: String,
    pub directed: bool,
    pub max_hops: usize,
    pub from: Vec<SymbolCard>,
    pub to: Vec<SymbolCard>,
    pub nodes: Vec<SymbolCard>,
    pub edges: Vec<RevRelation>,
    pub weakest_provenance: Option<Provenance>,
    pub unreadable_sources: usize,
}

fn file_card(path: &str) -> SymbolCard {
    SymbolCard {
        id: format!("file:{path}"),
        path: path.into(),
        name: path.into(),
        qualified: path.into(),
        kind: "file".into(),
        start: 1,
        end: 1,
        signature: String::new(),
        is_test: false,
        snippet: String::new(),
    }
}

fn lookup(
    index: &Navigation<'_>,
    name: &str,
    file: Option<&str>,
    imports: bool,
) -> Result<Vec<SymbolCard>> {
    if let Some(path) = name.strip_prefix("file:").or(imports.then_some(name))
        && index.contains_file(path)?
        && file.is_none_or(|f| f == path)
    {
        return Ok(vec![file_card(path)]);
    }
    let candidates = if let Some(symbol) = index
        .symbol(name)?
        .filter(|s| file.is_none_or(|f| f == s.path))
    {
        vec![symbol]
    } else {
        index.lookup(name, file)?
    };
    if imports {
        let mut files: Vec<_> = candidates.into_iter().map(|s| file_card(&s.path)).collect();
        files.dedup_by(|a, b| a.id == b.id);
        return Ok(files);
    }
    Ok(candidates)
}

fn endpoint(index: &Navigation<'_>, id: &str) -> Result<Option<SymbolCard>> {
    if let Some(path) = id.strip_prefix("file:") {
        return Ok(index.contains_file(path)?.then(|| file_card(path)));
    }
    index.symbol(id)
}

fn certainty(provenance: Provenance) -> u8 {
    match provenance {
        Provenance::Extracted => 2,
        Provenance::Inferred => 1,
        Provenance::Ambiguous => 0,
    }
}

impl CodeIndex<'_> {
    pub fn path_revision(&self, revision: &str, query: PathQuery<'_>) -> Result<GraphPath> {
        ensure!(
            (1..=64).contains(&query.max_hops),
            "max_hops must be between 1 and 64"
        );
        ensure!(
            crate::relations::known(query.relation),
            "unknown graph relation"
        );
        let repo = GitRepo::open(self.project)?;
        revision_cache::navigate(
            self.db,
            &repo,
            revision,
            &self.revision_paths,
            |commit, index| graph_path(commit, index, &query),
        )
    }
}

fn edge_target<'a>(edge: &'a RevRelation, node: &str) -> &'a str {
    if edge.from_id == node {
        &edge.to_id
    } else {
        &edge.from_id
    }
}

fn graph_path(commit: &str, index: &Navigation<'_>, query: &PathQuery<'_>) -> Result<GraphPath> {
    let relation = crate::relations::normalize(query.relation);
    let from = lookup(index, query.from, query.from_file, relation == "IMPORTS")?;
    let to = lookup(index, query.to, query.to_file, relation == "IMPORTS")?;
    let mut report = GraphPath {
        revision: commit.into(),
        status: "endpoint_not_found",
        relation,
        directed: query.directed,
        max_hops: query.max_hops,
        from,
        to,
        nodes: Vec::new(),
        edges: Vec::new(),
        weakest_provenance: None,
        unreadable_sources: index.unreadable_count()?,
    };
    if report.from.is_empty() || report.to.is_empty() {
        return Ok(report);
    }
    if report.from.len() != 1 || report.to.len() != 1 {
        report.status = "ambiguous_endpoint";
        return Ok(report);
    }
    let start = report.from[0].id.clone();
    let goal = report.to[0].id.clone();
    // On a cold cache build the selected adjacency once. The persistent
    // navigation index instead resolves each frontier directly through SQLite.
    let cold = if let Navigation::Graph(graph) = index {
        let mut adjacency = HashMap::<&str, Vec<&RevRelation>>::new();
        for edge in &graph.relations {
            if edge.kind == report.relation
                || report.relation == "ALL" && crate::relations::known(&edge.kind)
            {
                adjacency.entry(&edge.from_id).or_default().push(edge);
                if !query.directed {
                    adjacency.entry(&edge.to_id).or_default().push(edge);
                }
            }
        }
        Some(adjacency)
    } else {
        None
    };
    let local_symbols: Option<std::collections::HashSet<_>> =
        if let Navigation::Graph(graph) = index {
            Some(
                graph
                    .symbols
                    .iter()
                    .map(|symbol| symbol.id.as_str())
                    .collect(),
            )
        } else {
            None
        };
    let mut queue = VecDeque::from([(start.clone(), 0)]);
    let mut previous: HashMap<String, Option<(String, RevRelation)>> =
        HashMap::from([(start, None)]);
    let mut found = false;
    let mut limited = false;
    while let Some((node, depth)) = queue.pop_front() {
        if node == goal {
            found = true;
            break;
        }
        if depth >= query.max_hops {
            continue;
        }
        let mut edges: Vec<_> = if let Some(adjacency) = &cold {
            adjacency
                .get(node.as_str())
                .into_iter()
                .flatten()
                .map(|edge| (*edge).clone())
                .collect()
        } else {
            let mut edges = index.edges(&node, true, &report.relation)?;
            if !query.directed {
                edges.extend(index.edges(&node, false, &report.relation)?);
            }
            edges
        };
        edges.sort_by(|a, b| {
            certainty(b.provenance)
                .cmp(&certainty(a.provenance))
                .then_with(|| b.confidence.total_cmp(&a.confidence))
                .then_with(|| edge_target(a, &node).cmp(edge_target(b, &node)))
                .then_with(|| a.line.cmp(&b.line))
        });
        for edge in edges {
            let next = edge_target(&edge, &node).to_owned();
            if previous.contains_key(&next) {
                continue;
            }
            // External stubs and unresolved calls are excluded from paths.
            let known = if let Some(path) = next.strip_prefix("file:") {
                index.contains_file(path)?
            } else if let Some(symbols) = &local_symbols {
                symbols.contains(next.as_str())
            } else {
                next.starts_with(crate::STABLE_ID_VERSION) && index.symbol(&next)?.is_some()
            };
            if !known {
                continue;
            }
            if previous.len() >= 50_000 {
                limited = true;
                break;
            }
            previous.insert(next.clone(), Some((node.clone(), edge)));
            queue.push_back((next, depth + 1));
        }
        if limited {
            break;
        }
    }
    if !found {
        report.status = if limited {
            "visit_budget_exhausted"
        } else {
            "no_path_within_hops"
        };
        return Ok(report);
    }
    let mut ids = vec![goal.clone()];
    let mut path = goal;
    while let Some((parent, edge)) = &previous[&path] {
        report.edges.push(edge.clone());
        ids.push(parent.clone());
        path = parent.clone();
    }
    ids.reverse();
    report.edges.reverse();
    for id in ids {
        if let Some(node) = endpoint(index, &id)? {
            report.nodes.push(node);
        }
    }
    report.weakest_provenance = report
        .edges
        .iter()
        .map(|edge| edge.provenance)
        .min_by_key(|p| certainty(*p));
    report.status = "found";
    Ok(report)
}

#[derive(Debug, Serialize)]
pub struct FileOutline {
    pub revision: String,
    pub path: String,
    pub found: bool,
    pub symbols: Vec<SymbolCard>,
}

impl CodeIndex<'_> {
    pub fn outline_revision(&self, revision: &str, path: &str) -> Result<FileOutline> {
        let repo = GitRepo::open(self.project)?;
        revision_cache::navigate(
            self.db,
            &repo,
            revision,
            &self.revision_paths,
            |commit, index| {
                Ok(FileOutline {
                    revision: commit.into(),
                    path: path.into(),
                    found: index.contains_file(path)?,
                    symbols: index.outline(path)?,
                })
            },
        )
    }
}

#[derive(Debug, Serialize)]
pub struct CallerSite {
    pub caller: SymbolCard,
    pub line: usize,
    pub receiver: String,
    pub resolution: String,
    pub provenance: Provenance,
}

#[derive(Debug, Serialize)]
pub struct CallerCoverage {
    pub revision: String,
    pub definitions: Vec<SymbolCard>,
    pub resolved_count: usize,
    pub unresolved_name_count: usize,
    pub resolved: Vec<CallerSite>,
    /// AST call sites with a matching name, but an unresolved target. These
    /// are leads to inspect, not callers attributed to the queried definition.
    pub possible: Vec<CallerSite>,
    pub unreadable_sources: usize,
}

impl CodeIndex<'_> {
    pub fn callers_revision(
        &self,
        revision: &str,
        symbol: &str,
        file: Option<&str>,
        limit: usize,
    ) -> Result<CallerCoverage> {
        ensure!(
            (1..=200).contains(&limit),
            "caller limit must be between 1 and 200"
        );
        let repo = GitRepo::open(self.project)?;
        revision_cache::navigate(
            self.db,
            &repo,
            revision,
            &self.revision_paths,
            |commit, index| {
                let definitions = lookup(index, symbol, file, false)?;
                let mut report = CallerCoverage {
                    revision: commit.into(),
                    definitions,
                    resolved_count: 0,
                    unresolved_name_count: 0,
                    resolved: Vec::new(),
                    possible: Vec::new(),
                    unreadable_sources: index.unreadable_count()?,
                };
                if report.definitions.len() != 1 {
                    return Ok(report);
                }
                let target = &report.definitions[0];
                let resolved = index.edges(&target.id, false, "CALLS")?;
                let unresolved = index.unresolved_calls(&target.name)?;
                for (edges, count, sites, resolved) in [
                    (
                        resolved,
                        &mut report.resolved_count,
                        &mut report.resolved,
                        true,
                    ),
                    (
                        unresolved,
                        &mut report.unresolved_name_count,
                        &mut report.possible,
                        false,
                    ),
                ] {
                    for edge in edges {
                        if resolved && edge.confidence <= 0.0 {
                            continue;
                        }
                        let Some(caller) = index.symbol(&edge.from_id)? else {
                            continue;
                        };
                        *count += 1;
                        if sites.len() < limit {
                            sites.push(CallerSite {
                                caller,
                                line: edge.line,
                                receiver: edge.call_receiver,
                                resolution: edge.resolution,
                                provenance: edge.provenance,
                            });
                        }
                    }
                }
                Ok(report)
            },
        )
    }
}
