//! Shared, deterministic topology analysis and committed architecture projection.
use serde::{Deserialize, Serialize};

mod changes;
#[cfg(test)]
mod integration;
pub use changes::*;
mod navigation;
pub use navigation::*;
mod projection;
mod report;
pub use projection::*;
pub use report::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Links {
    pub incoming: BTreeMap<usize, usize>,
    pub outgoing: BTreeMap<usize, usize>,
}

/// Add one directed relation occurrence to a graph.
pub fn connect(links: &mut [Links], from: usize, to: usize) {
    connect_weighted(links, from, to, 1);
}

/// Merge a source chunk's already aggregated relation multiplicity.
pub fn connect_weighted(links: &mut [Links], from: usize, to: usize, count: usize) {
    if count != 0 {
        *links[from].outgoing.entry(to).or_default() += count;
        *links[to].incoming.entry(from).or_default() += count;
    }
}
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Community {
    /// Stable across revisions when the architecture projection has a cached predecessor.
    pub id: String,
    pub members: Vec<usize>,
    /// Representative directory, ranked by internal connections.
    pub hub: usize,
    pub internal_weight: usize,
    /// Incoming and outgoing weight across the community boundary.
    pub external_weight: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub members: Vec<usize>,
    /// A directed cycle witness, with its starting node repeated at the end.
    pub path: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Architecture {
    pub community_of: Vec<usize>,
    pub communities: Vec<Community>,
    pub hubs: Vec<usize>,
    pub cycles: Vec<Cycle>,
}

impl Architecture {
    pub fn new(links: &[Links]) -> Self {
        let community_of = communities(undirected(links), 1.0);
        Self::from_partition(links, community_of, Vec::new())
    }

    fn from_partition(links: &[Links], community_of: Vec<usize>, ids: Vec<String>) -> Self {
        let count = community_of.iter().max().map_or(0, |group| group + 1);
        let mut groups: Vec<_> = (0..count)
            .map(|group| Community {
                id: ids.get(group).cloned().unwrap_or_else(|| group.to_string()),
                members: Vec::new(),
                hub: 0,
                internal_weight: 0,
                external_weight: 0,
            })
            .collect();
        for (node, &group) in community_of.iter().enumerate() {
            groups[group].members.push(node);
            for (&target, &weight) in &links[node].outgoing {
                let other = community_of[target];
                if group == other {
                    groups[group].internal_weight += weight;
                } else {
                    groups[group].external_weight += weight;
                    groups[other].external_weight += weight;
                }
            }
        }
        // Rank the representative using neighbor count first, then total evidence
        // weight. Reciprocal links do not count as two distinct neighbors.
        for (group, item) in groups.iter_mut().enumerate() {
            item.hub = *item
                .members
                .iter()
                .max_by_key(|&&node| {
                    (
                        degree(&links[node], node, |other| community_of[other] == group),
                        degree(&links[node], node, |_| true),
                        std::cmp::Reverse(node),
                    )
                })
                .expect("every community has a member");
        }
        Self {
            community_of,
            communities: groups,
            hubs: ranked_hubs(links),
            cycles: directed_cycles(links),
        }
    }
}

pub fn ranked_hubs(links: &[Links]) -> Vec<usize> {
    let mut ranked: Vec<_> = links
        .iter()
        .enumerate()
        .map(|(node, edges)| (node, degree(edges, node, |_| true)))
        .collect();
    ranked.retain(|(_, degree)| degree.0 > 0);
    ranked.sort_by_key(|(node, degree)| (std::cmp::Reverse(*degree), *node));
    ranked.into_iter().map(|(node, _)| node).collect()
}

pub fn degree(links: &Links, node: usize, contains: impl Fn(usize) -> bool) -> (usize, usize) {
    let mut neighbors = BTreeSet::new();
    let mut weight = 0;
    for (&other, &n) in links.incoming.iter().chain(&links.outgoing) {
        if other != node && contains(other) {
            neighbors.insert(other);
            weight += n;
        }
    }
    (neighbors.len(), weight)
}

type Adjacency = Vec<BTreeMap<usize, f64>>;

fn undirected(links: &[Links]) -> Adjacency {
    let mut graph = vec![BTreeMap::new(); links.len()];
    for (from, edges) in links.iter().enumerate() {
        for (&to, &weight) in &edges.outgoing {
            if weight > 0 {
                // Symmetrize directed weights for modularity. A self-loop is
                // stored twice, making the sum of degrees twice the edge weight.
                *graph[from].entry(to).or_default() += weight as f64;
                *graph[to].entry(from).or_default() += weight as f64;
            }
        }
    }
    graph
}

/// Weighted Louvain-style local modularity optimization and coarsening. Stable
/// input order and strictly improving moves make labels repeatable for a given
/// committed graph. Unconnected nodes remain separate communities.
fn communities(mut graph: Adjacency, resolution: f64) -> Vec<usize> {
    let mut original: Vec<_> = (0..graph.len()).collect();
    while graph.len() > 1 {
        let (level, count) = optimize(&graph, resolution);
        if count == graph.len() {
            break;
        }
        for group in &mut original {
            *group = level[*group];
        }
        // Preserve every original edge, including intra-community self-loops.
        let mut coarsened = vec![BTreeMap::new(); count];
        for (from, neighbors) in graph.iter().enumerate() {
            for (&to, &weight) in neighbors {
                *coarsened[level[from]].entry(level[to]).or_default() += weight;
            }
        }
        graph = coarsened;
    }
    original
}

fn optimize(graph: &Adjacency, resolution: f64) -> (Vec<usize>, usize) {
    let count = graph.len();
    let degrees: Vec<f64> = graph.iter().map(|edges| edges.values().sum()).collect();
    let twice_weight: f64 = degrees.iter().sum();
    let mut membership: Vec<_> = (0..count).collect();
    if twice_weight == 0.0 {
        return (membership, count);
    }
    let mut volume = degrees.clone();
    let mut sizes = vec![1; count];
    let mut empty = BTreeSet::new();
    // A bounded number of full sweeps keeps the Studio background job predictable
    // even on graphs with many near-tied community assignments.
    for _ in 0..64 {
        let mut changed = false;
        for (node, edges) in graph.iter().enumerate() {
            let k = degrees[node];
            if k == 0.0 {
                continue;
            }
            let old = membership[node];
            let mut weights: BTreeMap<usize, f64> = BTreeMap::new();
            for (&neighbor, &weight) in edges {
                if node != neighbor {
                    *weights.entry(membership[neighbor]).or_default() += weight;
                }
            }
            volume[old] -= k;
            sizes[old] -= 1;
            if sizes[old] == 0 {
                empty.insert(old);
                volume[old] = 0.0;
            }
            // After removing this node, score re-insertion into each neighboring
            // community by modularity gain (constant factors cancel on comparison).
            let score = |group| {
                weights.get(&group).copied().unwrap_or_default()
                    - resolution * k * volume[group] / twice_weight
            };
            let mut best = old;
            let mut gain = score(old);
            for &candidate in weights.keys().chain(empty.first()) {
                let next = score(candidate);
                // Retain the existing assignment on a tie to avoid oscillation.
                if next > gain + 1e-10 {
                    best = candidate;
                    gain = next;
                }
            }
            membership[node] = best;
            volume[best] += k;
            sizes[best] += 1;
            empty.remove(&best);
            changed |= best != old;
        }
        if !changed {
            break;
        }
    }
    // Normalize labels by first member, independent of transient optimizer IDs.
    let mut ids = BTreeMap::new();
    for group in &mut membership {
        let next = ids.len();
        *group = *ids.entry(*group).or_insert(next);
    }
    (membership, ids.len())
}

/// Find a shortest path in the existing relation graph. Every pair is adjacent;
/// no synthetic edges or direction changes are introduced in directed mode.
pub fn shortest_path(
    links: &[Links],
    from: usize,
    to: usize,
    directed: bool,
    max_hops: usize,
) -> Option<Vec<usize>> {
    bfs(links, from, to, directed, max_hops, |_| true)
}

fn bfs(
    links: &[Links],
    from: usize,
    to: usize,
    directed: bool,
    max_hops: usize,
    contains: impl Fn(usize) -> bool,
) -> Option<Vec<usize>> {
    if from >= links.len() || to >= links.len() || !contains(from) || !contains(to) {
        return None;
    }
    // Track only visited nodes, important when finding a witness separately for
    // every small SCC in a large repository.
    let mut previous = HashMap::from([(from, from)]);
    let mut queue = VecDeque::from([(from, 0)]);
    while let Some((node, depth)) = queue.pop_front() {
        if node == to {
            let mut path = vec![to];
            while *path.last()? != from {
                path.push(*previous.get(path.last()?)?);
            }
            path.reverse();
            return Some(path);
        }
        if depth >= max_hops {
            continue;
        }
        let outgoing = links[node].outgoing.keys();
        let incoming = (!directed)
            .then(|| links[node].incoming.keys())
            .into_iter()
            .flatten();
        for &other in outgoing.chain(incoming) {
            if contains(other)
                && let std::collections::hash_map::Entry::Vacant(entry) = previous.entry(other)
            {
                entry.insert(node);
                queue.push_back((other, depth + 1));
            }
        }
    }
    None
}

/// Identify strongly connected components by iterative Kosaraju traversals. This
/// avoids recursive stack growth on repositories with long dependency chains.
pub fn directed_cycles(links: &[Links]) -> Vec<Cycle> {
    let mut seen = vec![false; links.len()];
    let mut finish = Vec::with_capacity(links.len());
    for root in 0..links.len() {
        if seen[root] {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((node, leaving)) = stack.pop() {
            if leaving {
                finish.push(node);
            } else if !std::mem::replace(&mut seen[node], true) {
                stack.push((node, true));
                for &child in links[node].outgoing.keys().rev() {
                    if !seen[child] {
                        stack.push((child, false));
                    }
                }
            }
        }
    }
    seen.fill(false);
    let mut result = Vec::new();
    for root in finish.into_iter().rev() {
        if seen[root] {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![root];
        seen[root] = true;
        while let Some(node) = stack.pop() {
            component.push(node);
            for &parent in links[node].incoming.keys() {
                if !std::mem::replace(&mut seen[parent], true) {
                    stack.push(parent);
                }
            }
        }
        component.sort_unstable();
        let start = component[0];
        if component.len() == 1 {
            if links[start].outgoing.contains_key(&start) {
                result.push(Cycle {
                    members: component,
                    path: vec![start, start],
                });
            }
            continue;
        }
        if let Some(&next) = links[start]
            .outgoing
            .keys()
            .find(|&&other| other != start && component.binary_search(&other).is_ok())
            && let Some(back) = bfs(links, next, start, true, component.len(), |node| {
                component.binary_search(&node).is_ok()
            })
        {
            let mut path = vec![start];
            path.extend(back);
            result.push(Cycle {
                members: component,
                path,
            });
        }
    }
    result.sort_by_key(|cycle| (std::cmp::Reverse(cycle.members.len()), cycle.members[0]));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(size: usize, edges: &[(usize, usize, usize)]) -> Vec<Links> {
        let mut links: Vec<_> = (0..size).map(|_| Links::default()).collect();
        for &(from, to, count) in edges {
            for _ in 0..count {
                connect(&mut links, from, to);
            }
        }
        links
    }

    #[test]
    fn weighted_communities_follow_connections_and_preserve_isolates() {
        // Interleaved IDs represent unrelated directory names. The dense groups
        // should be identified by actual dependency topology, not their order.
        let links = graph(
            7,
            &[
                (0, 2, 8),
                (2, 4, 8),
                (4, 0, 8),
                (1, 3, 8),
                (3, 5, 8),
                (5, 1, 8),
                (4, 1, 1),
            ],
        );
        let report = Architecture::new(&links);
        assert_eq!(report, Architecture::new(&links));
        assert_eq!(report.community_of, [0, 1, 0, 1, 0, 1, 2]);
        assert_eq!(report.communities[0].internal_weight, 24);
        assert_eq!(report.communities[0].external_weight, 1);
        assert_eq!(report.communities[1].external_weight, 1);
        assert_eq!(report.communities[2].members, [6]);
        assert!(!report.hubs.contains(&6));
    }

    #[test]
    fn cycles_are_directed_witnesses_and_do_not_include_dependents() {
        let links = graph(
            7,
            &[
                (0, 1, 1),
                (1, 2, 1),
                (2, 0, 1),
                (1, 3, 1),
                (4, 4, 1),
                (5, 6, 1),
            ],
        );
        let report = Architecture::new(&links);
        assert_eq!(report.cycles.len(), 2);
        assert_eq!(report.cycles[0].members, [0, 1, 2]);
        assert_eq!(report.cycles[0].path, [0, 1, 2, 0]);
        assert_eq!(report.cycles[1].path, [4, 4]);
        for cycle in report.cycles {
            assert!(
                cycle
                    .path
                    .windows(2)
                    .all(|edge| links[edge[0]].outgoing.contains_key(&edge[1]))
            );
        }
    }

    #[test]
    fn path_respects_direction_and_hop_budget() {
        let links = graph(6, &[(0, 1, 1), (1, 2, 1), (0, 3, 1), (3, 4, 1), (4, 2, 1)]);
        assert_eq!(shortest_path(&links, 0, 2, true, 2), Some(vec![0, 1, 2]));
        assert_eq!(shortest_path(&links, 0, 2, true, 1), None);
        assert_eq!(shortest_path(&links, 2, 0, true, 6), None);
        assert_eq!(shortest_path(&links, 2, 0, false, 2), Some(vec![2, 1, 0]));
        assert_eq!(shortest_path(&links, 5, 5, true, 0), Some(vec![5]));
        assert_eq!(shortest_path(&links, 5, 0, false, 6), None);
    }
}
