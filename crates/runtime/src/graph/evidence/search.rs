use super::{Entity, Graph, Hyperedge, Id, Link};
use anyhow::{Result, bail, ensure};
use memora_code::Provenance;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};

const MAX_STATES: usize = 200_000;
const UNIT: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Out,
    In,
    Both,
}

impl Direction {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "out" => Self::Out,
            "in" => Self::In,
            "both" => Self::Both,
            _ => bail!("direction must be out, in or both"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Bfs,
    Dfs,
}

#[derive(Debug, Clone)]
pub struct Filters {
    pub direction: Direction,
    pub relations: Vec<String>,
    pub min_confidence: f64,
    pub depth: usize,
}

impl Filters {
    fn validate(&self, max_depth: usize) -> Result<()> {
        ensure!(
            (1..=max_depth).contains(&self.depth),
            "depth must be 1..{max_depth}"
        );
        ensure!(
            (0.0..=1.0).contains(&self.min_confidence),
            "min_confidence must be 0..1"
        );
        ensure!(
            self.relations.len() <= 64
                && self
                    .relations
                    .iter()
                    .all(|s| !s.is_empty() && s.len() <= 80),
            "expected at most 64 relation names of 1..80 bytes"
        );
        Ok(())
    }

    fn allows(&self, edge: &super::Edge) -> bool {
        edge.evidence.confidence >= self.min_confidence
            && (self.relations.is_empty()
                || self
                    .relations
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(&edge.evidence.relation)))
    }

    fn step(&self, edge: &super::Edge, at: Id) -> Option<Id> {
        if !self.allows(edge) {
            return None;
        }
        if at == edge.src && self.direction != Direction::In {
            Some(edge.dst)
        } else if at == edge.dst && self.direction != Direction::Out {
            Some(edge.src)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub struct PathRequest {
    pub source: String,
    pub target: String,
    pub filters: Filters,
    pub weighted: bool,
}

#[derive(Debug)]
pub struct QueryRequest {
    pub query: String,
    pub seeds: Vec<String>,
    pub strategy: Strategy,
    pub expand_hubs: bool,
    pub filters: Filters,
    pub limit: usize,
    pub budget: usize,
}

#[derive(Debug, Serialize)]
pub struct Step<'a> {
    #[serde(flatten)]
    pub edge: Link<'a>,
    pub reversed: bool,
}

#[derive(Debug, Serialize)]
pub struct PathReport<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub calls_only: bool,
    pub direction: Direction,
    pub max_depth: usize,
    pub found: bool,
    pub status: &'static str,
    pub weighted: bool,
    pub visited: usize,
    pub hops: usize,
    pub confidence: Option<f64>,
    pub provenance: Option<Provenance>,
    pub cost: Option<f64>,
    pub nodes: Vec<&'a Entity>,
    pub edges: Vec<Step<'a>>,
}

#[derive(Debug, Serialize)]
pub struct Reached<'a> {
    #[serde(flatten)]
    pub node: &'a Entity,
    pub depth: usize,
}

#[derive(Debug, Serialize)]
pub struct QueryReport<'a> {
    pub strategy: Strategy,
    pub seeds: Vec<&'a str>,
    pub nodes: Vec<Reached<'a>>,
    pub edges: Vec<Link<'a>>,
    pub hyperedges: Vec<&'a Hyperedge>,
    pub skipped_hubs: usize,
    pub truncated: bool,
}

fn penalty(edge: &super::Edge, weighted: bool) -> u64 {
    if !weighted {
        return UNIT;
    }
    let evidence = &edge.evidence;
    let extra = match evidence.relation.as_str() {
        "CONTAINS" | "IMPORTS" => 0.75,
        "SIMILAR_TO" | "SEMANTICALLY_SIMILAR_TO" | "CONCEPTUALLY_RELATED_TO" => 1.0,
        _ => 0.0,
    };
    let score = evidence.confidence.max(0.000_001);
    ((1.0 + extra - 3.0 * score.ln()) * UNIT as f64).round() as u64
}

type Position = (Id, usize);
#[derive(Clone, Copy)]
struct Visit {
    cost: u64,
    weakness: u64,
    via: Option<(Position, usize)>,
}

impl Graph {
    pub(super) fn resolve(&self, value: &str, symbols_only: bool) -> Result<Id> {
        let value = value.trim();
        ensure!(
            !value.is_empty() && value.len() <= 2048,
            "expected a nonempty graph id or label"
        );
        if let Some(&id) = self.ids.get(value)
            && (!symbols_only || self.nodes[id].kind == "code_symbol")
        {
            return Ok(id);
        }
        let text = value.strip_suffix("()").unwrap_or(value);
        let mut matches = vec![];
        let mut folded = vec![];
        for (id, node) in self.nodes.iter().enumerate() {
            if symbols_only && node.kind != "code_symbol" {
                continue;
            }
            let symbol = node.kind == "code_symbol";
            let name = if symbol {
                text.strip_prefix(&node.source_file)
                    .and_then(|s| s.strip_prefix("::"))
                    .unwrap_or(text)
            } else {
                text
            };
            if node.matches(name)
                || (symbol && name.contains('.') && node.label == name.replace('.', "::"))
            {
                matches.push(id);
            } else if node.label.eq_ignore_ascii_case(name) {
                folded.push(id);
            }
        }
        if matches.is_empty() {
            matches = folded;
        }
        match matches.as_slice() {
            [id] => Ok(*id),
            [] => bail!("unknown graph endpoint {value}"),
            _ => bail!(
                "ambiguous graph endpoint {value}, choose an id from {}",
                matches
                    .iter()
                    .take(8)
                    .map(|&i| self.nodes[i].id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    pub fn path(&self, request: &PathRequest) -> Result<PathReport<'_>> {
        self.route(request, false)
    }

    pub fn chain(
        &self,
        source: &str,
        target: &str,
        depth: usize,
        min_confidence: f64,
    ) -> Result<PathReport<'_>> {
        self.route(
            &PathRequest {
                source: source.into(),
                target: target.into(),
                weighted: false,
                filters: Filters {
                    depth,
                    min_confidence,
                    direction: Direction::Out,
                    relations: vec!["CALLS".into(), "ASYNC_CALLS".into()],
                },
            },
            true,
        )
    }

    /// Dijkstra on (entity, hops), with unit costs for fewest-hop paths.
    /// A cheaper long prefix must not consume the budget of a shorter prefix.
    fn route(&self, request: &PathRequest, calls_only: bool) -> Result<PathReport<'_>> {
        let filters = &request.filters;
        filters.validate(32)?;
        let source = self.resolve(&request.source, calls_only)?;
        let target = self.resolve(&request.target, calls_only)?;
        let mut report = PathReport {
            source: &self.nodes[source].id,
            target: &self.nodes[target].id,
            calls_only,
            direction: filters.direction,
            max_depth: filters.depth,
            found: false,
            status: "not_found",
            weighted: request.weighted,
            visited: 0,
            hops: 0,
            confidence: None,
            provenance: None,
            cost: None,
            nodes: vec![],
            edges: vec![],
        };
        let mut queue = BinaryHeap::from([Reverse((0, 0, 0, source))]);
        let mut visits = HashMap::from([(
            (source, 0),
            Visit {
                cost: 0,
                weakness: 0,
                via: None,
            },
        )]);
        while let Some(Reverse((cost, weakness, depth, at))) = queue.pop() {
            let position = (at, depth);
            let saved = visits[&position];
            if (cost, weakness) != (saved.cost, saved.weakness) {
                continue;
            }
            report.visited += 1;
            if at == target {
                let mut nodes = vec![&self.nodes[at]];
                let mut edges = vec![];
                let mut confidence = 1.0_f64;
                let mut provenance = Provenance::Extracted;
                let mut cursor = position;
                while let Some((prev, index)) = visits[&cursor].via {
                    let edge = &self.edges[index];
                    confidence = confidence.min(edge.evidence.confidence);
                    provenance = match (provenance, edge.evidence.provenance) {
                        (Provenance::Ambiguous, _) | (_, Provenance::Ambiguous) => {
                            Provenance::Ambiguous
                        }
                        (Provenance::Inferred, _) | (_, Provenance::Inferred) => {
                            Provenance::Inferred
                        }
                        _ => Provenance::Extracted,
                    };
                    edges.push(Step {
                        edge: self.link(index),
                        reversed: edge.src != prev.0,
                    });
                    nodes.push(&self.nodes[prev.0]);
                    cursor = prev;
                }
                nodes.reverse();
                edges.reverse();
                return Ok(PathReport {
                    found: true,
                    status: "found",
                    hops: depth,
                    confidence: Some(confidence),
                    provenance: Some(provenance),
                    cost: Some(cost as f64 / UNIT as f64),
                    nodes,
                    edges,
                    ..report
                });
            }
            for &index in &self.adjacent[at] {
                let edge = &self.edges[index];
                let Some(next) = filters.step(edge, at) else {
                    continue;
                };
                let next_cost = cost + penalty(edge, request.weighted);
                let next_weakness =
                    weakness.max(UNIT - (edge.evidence.confidence * UNIT as f64).round() as u64);
                if (0..=depth + 1).any(|d| {
                    visits
                        .get(&(next, d))
                        .is_some_and(|v| (v.cost, v.weakness) <= (next_cost, next_weakness))
                }) {
                    continue;
                }
                if depth == filters.depth {
                    report.status = "depth_limit";
                    continue;
                }
                if visits.len() >= MAX_STATES {
                    report.status = "search_limit";
                    break;
                }
                visits.insert(
                    (next, depth + 1),
                    Visit {
                        cost: next_cost,
                        weakness: next_weakness,
                        via: Some((position, index)),
                    },
                );
                queue.push(Reverse((next_cost, next_weakness, depth + 1, next)));
            }
            if report.status == "search_limit" {
                break;
            }
        }
        Ok(report)
    }
}

fn tokens(text: &str) -> BTreeSet<String> {
    let mut result = memora_context::retrieval::terms_from_chars(text.chars());
    if text
        .as_bytes()
        .windows(2)
        .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase())
    {
        let mut words = String::new();
        let mut lower = false;
        for c in text.chars() {
            if lower && c.is_ascii_uppercase() {
                words.push(' ');
            }
            words.push(c);
            lower = c.is_ascii_lowercase();
        }
        result.extend(memora_context::retrieval::terms_from_chars(words.chars()));
    }
    result
}

fn bytes(item: &impl Serialize) -> Result<usize> {
    Ok(serde_json::to_vec(item)?.len() + 1)
}

impl Graph {
    fn seeds(&self, request: &QueryRequest) -> Result<Vec<Id>> {
        ensure!(request.seeds.len() <= 12, "at most 12 seeds");
        ensure!(request.query.len() <= 2048, "query exceeds 2048 bytes");
        let mut seeds = vec![];
        for endpoint in &request.seeds {
            let id = self.resolve(endpoint, false)?;
            if !seeds.contains(&id) {
                seeds.push(id);
            }
        }
        if !seeds.is_empty() {
            ensure!(
                seeds.len() <= request.limit,
                "limit smaller than seed count"
            );
            return Ok(seeds);
        }
        let query = request.query.trim();
        ensure!(!query.is_empty(), "provide a query or at least one seed");
        if let Ok(id) = self.resolve(query, false) {
            return Ok(vec![id]);
        }
        let terms: Vec<_> = tokens(query).into_iter().take(32).collect();
        let mut frequency = vec![0usize; terms.len()];
        let mut matches = vec![];
        let mut paths = HashMap::new();
        let mut total = 0usize;
        let mut bodies = 0usize;
        let phrase = query.to_lowercase();
        for (id, node) in self.nodes.iter().enumerate() {
            let label = tokens(&node.label);
            let body = tokens(&node.text);
            if !body.is_empty() {
                total += body.len();
                bodies += 1;
            }
            let path = paths
                .entry(node.source_file.as_str())
                .or_insert_with(|| tokens(&node.source_file));
            let mut hits = vec![];
            for (i, term) in terms.iter().enumerate() {
                let boost = if label.contains(term) {
                    Some(4.0)
                } else if body.contains(term) {
                    None
                } else if path.contains(term) {
                    Some(0.5)
                } else {
                    continue;
                };
                frequency[i] += 1;
                hits.push((i, boost));
            }
            let name = node.label.to_lowercase();
            let bonus = if name == phrase || node.matches(query) {
                100.0
            } else if name.contains(&phrase) {
                10.0
            } else {
                0.0
            };
            if !hits.is_empty() || bonus > 0.0 {
                matches.push((id, hits, bonus, label.len(), body.len()));
            }
        }
        let want_tests = phrase.contains("test") || phrase.contains("测试");
        // Prefer an entity that explains the whole question over a verbose
        // qualified name that happens to contain a few unrelated words.
        let reachable = frequency.iter().filter(|&&n| n > 0).count().max(1);
        let average = total.max(1) as f64 / bodies.max(1) as f64;
        let mut ranked = matches
            .into_iter()
            .map(|(id, hits, bonus, words, body_len)| {
                // BM25 length normalization for binary body hits (k1=1.2,
                // b=0.75). Title and file evidence are separate fields.
                let relative_len = body_len as f64 / average;
                let body_weight = 2.5 * 2.2 / (1.0 + 1.2 * (0.25 + 0.75 * relative_len));
                let score = hits.iter().fold(bonus, |s, &(i, weight)| {
                    s + weight.unwrap_or(body_weight)
                        * (1.0 + ((self.nodes.len() + 1) as f64 / (frequency[i] + 1) as f64).ln())
                });
                let coverage = hits.len() as f64 / reachable as f64;
                let specificity = (6.0 / words.max(6) as f64).sqrt();
                let weight = if !want_tests && self.nodes[id].is_test {
                    0.65
                } else {
                    1.0
                };
                (id, score * weight * (0.25 + 0.75 * coverage) * specificity)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let floor = ranked.first().map_or(0.0, |x| x.1 * 0.45);
        Ok(ranked
            .into_iter()
            .take(3.min(request.limit))
            .filter(|(_, s)| *s >= floor)
            .map(|x| x.0)
            .collect())
    }

    /// Traverse the visible graph first, then fill in edges among reached
    /// nodes. Reserve a discovery edge with each node so a byte limit cannot
    /// strand its evidence. DFS reopens a node reached later at lower depth.
    pub fn query(&self, request: &QueryRequest) -> Result<QueryReport<'_>> {
        request.filters.validate(12)?;
        ensure!((1..=256).contains(&request.limit), "limit must be 1..256");
        ensure!(
            (1024..=262144).contains(&request.budget),
            "budget must be 1024..262144 bytes"
        );
        let seeds = self.seeds(request)?;
        let mut report = QueryReport {
            strategy: request.strategy,
            seeds: seeds.iter().map(|&id| self.nodes[id].id.as_str()).collect(),
            nodes: vec![],
            edges: vec![],
            hyperedges: vec![],
            skipped_hubs: 0,
            truncated: false,
        };
        let mut used = bytes(&report)? + 16;
        let mut seen = HashMap::new();
        let mut kept = HashSet::new();
        let mut queue = VecDeque::new();
        for &id in &seeds {
            let reached = Reached {
                node: &self.nodes[id],
                depth: 0,
            };
            used += bytes(&reached)?;
            ensure!(used <= request.budget, "increase budget to fit the seeds");
            seen.insert(id, report.nodes.len());
            report.nodes.push(reached);
            queue.push_back((id, 0, None));
        }
        let hubs = if request.expand_hubs {
            HashSet::new()
        } else {
            self.hubs(&request.filters)
        };
        let mut expansions = 0;
        while let Some((at, depth, via)) = queue.pop_front() {
            if let Some(edge) = via {
                if let Some(&i) = seen.get(&at) {
                    if report.nodes[i].depth <= depth {
                        continue;
                    }
                    // Keep a shorter DFS discovery edge with its depth, even
                    // if the budget cannot fit every induced edge.
                    // Descendants of a reopened node may follow the same
                    // edge again. Its original evidence already paid the
                    // byte cost. A parallel edge has its own index.
                    if !kept.contains(&edge) {
                        let link = self.link(edge);
                        let size = bytes(&link)?;
                        if used + size > request.budget {
                            report.truncated = true;
                            continue;
                        }
                        used += size;
                        kept.insert(edge);
                        report.edges.push(link);
                    }
                    report.nodes[i].depth = depth;
                } else {
                    let reached = Reached {
                        node: &self.nodes[at],
                        depth,
                    };
                    let link = self.link(edge);
                    let size = bytes(&reached)? + bytes(&link)?;
                    if report.nodes.len() == request.limit || used + size > request.budget {
                        report.truncated = true;
                        continue;
                    }
                    used += size;
                    kept.insert(edge);
                    seen.insert(at, report.nodes.len());
                    report.nodes.push(reached);
                    report.edges.push(link);
                }
            }
            if depth == request.filters.depth {
                continue;
            }
            if depth > 0 && hubs.contains(&at) {
                report.skipped_hubs += 1;
                report.truncated = true;
                continue;
            }
            let mut neighbors = Vec::new();
            for &i in &self.adjacent[at] {
                expansions += 1;
                if expansions > MAX_STATES {
                    report.truncated = true;
                    break;
                }
                if let Some(next) = request.filters.step(&self.edges[i], at)
                    && seen
                        .get(&next)
                        .is_none_or(|&j| report.nodes[j].depth > depth + 1)
                {
                    neighbors.push((penalty(&self.edges[i], true), i, next));
                }
            }
            neighbors.sort_unstable();
            if request.strategy == Strategy::Dfs {
                neighbors.reverse();
            }
            for (_, index, next) in neighbors {
                let item = (next, depth + 1, Some(index));
                match request.strategy {
                    Strategy::Bfs => queue.push_back(item),
                    Strategy::Dfs => queue.push_front(item),
                }
            }
        }
        // Include parallel relations and cycles, preserving their orientation.
        for (i, edge) in self.edges.iter().enumerate() {
            if !seen.contains_key(&edge.src)
                || !seen.contains_key(&edge.dst)
                || !request.filters.allows(edge)
                || kept.contains(&i)
            {
                continue;
            }
            let link = self.link(i);
            let size = bytes(&link)?;
            if used + size > request.budget {
                report.truncated = true;
                break;
            }
            used += size;
            report.edges.push(link);
        }
        for group in &self.hyperedges {
            if group
                .members
                .iter()
                .all(|name| seen.contains_key(&self.ids[name]))
            {
                let size = bytes(group)?;
                if used + size > request.budget {
                    report.truncated = true;
                    break;
                }
                used += size;
                report.hyperedges.push(group);
            }
        }
        Ok(report)
    }

    // Count distinct reachable neighbors. Repeated field reads at separate
    // sites should not suppress a function with only a few callees.
    fn hubs(&self, filters: &Filters) -> HashSet<Id> {
        let mut degrees = vec![0usize; self.nodes.len()];
        let mut last_source = vec![usize::MAX; self.nodes.len()];
        let mut candidates = vec![];
        for (at, edges) in self.adjacent.iter().enumerate() {
            for &i in edges {
                if let Some(next) = filters.step(&self.edges[i], at)
                    && at != next
                    && last_source[next] != at
                {
                    last_source[next] = at;
                    degrees[at] += 1;
                }
            }
            if degrees[at] >= 50 {
                candidates.push((at, degrees[at]));
            }
        }
        if candidates.is_empty() {
            return HashSet::new();
        }
        let p99 = (degrees.len() - 1) * 99 / 100;
        let threshold = *degrees.select_nth_unstable(p99).1;
        candidates
            .into_iter()
            .filter(|(_, d)| *d >= threshold)
            .map(|(i, _)| i)
            .collect()
    }
}
