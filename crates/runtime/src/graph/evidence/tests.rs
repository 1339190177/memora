use super::*;
use std::collections::HashSet;

fn make_graph(n: usize, edges: &[(usize, usize, &str, f64)]) -> Graph {
    let mut graph = Graph::default();
    for i in 0..n {
        graph.insert(Entity::new(
            format!("id:{i}"),
            "code_symbol",
            &format!("n{i}"),
            "src.rs",
            i + 1,
        ));
    }
    for &(a, b, kind, score) in edges {
        let p = if score < 0.5 {
            Provenance::Ambiguous
        } else if score < 1. || kind == "DATA_FLOWS" {
            Provenance::Inferred
        } else {
            Provenance::Extracted
        };
        graph.connect(
            a,
            b,
            Evidence::new(kind, "src.rs", a + 1, "test").scored(p, score),
        );
    }
    graph.finish();
    graph
}

fn request(a: usize, b: usize, depth: usize, weighted: bool) -> PathRequest {
    PathRequest {
        source: format!("n{a}"),
        target: format!("n{b}"),
        weighted,
        filters: Filters {
            direction: Direction::Out,
            min_confidence: 0.,
            relations: vec![],
            depth,
        },
    }
}

#[test]
fn minimum_hops_versus_stronger_evidence_and_minimum_confidence() {
    let graph = make_graph(
        5,
        &[
            (0, 1, "REFERENCES", 0.85),
            (1, 2, "REFERENCES", 0.75),
            (2, 3, "DATA_FLOWS", 1.),
            (2, 3, "CALLS", 1.),
            (4, 2, "TESTS", 1.),
            (0, 3, "CONCEPTUALLY_RELATED_TO", 0.3),
        ],
    );
    let mut req = request(0, 3, 4, false);
    let short = graph.path(&req).unwrap();
    assert_eq!(
        (short.hops, short.confidence, short.provenance),
        (1, Some(0.3), Some(Provenance::Ambiguous))
    );
    req.weighted = true;
    let best = graph.path(&req).unwrap();
    assert_eq!(
        (best.hops, best.confidence, best.provenance),
        (3, Some(0.75), Some(Provenance::Inferred))
    );
    assert_eq!(best.edges[2].edge.evidence.relation, "CALLS");
    req.weighted = false;
    req.filters.min_confidence = 0.75;
    assert_eq!(graph.path(&req).unwrap().hops, 3);
    req.filters.min_confidence = 0.8;
    assert!(!graph.path(&req).unwrap().found);
    let mut reverse = request(3, 0, 4, false);
    assert!(!graph.path(&reverse).unwrap().found);
    reverse.filters.direction = Direction::Both;
    reverse.filters.relations = vec!["references".into(), "calls".into()];
    assert!(
        graph
            .path(&reverse)
            .unwrap()
            .edges
            .iter()
            .all(|s| s.reversed)
    );
    let zero = graph.path(&request(3, 3, 1, true)).unwrap();
    assert_eq!(
        (zero.hops, zero.cost, zero.confidence),
        (0, Some(0.), Some(1.))
    );
    assert!(graph.path(&request(1, 2, 33, false)).is_err());
    assert!(graph.chain("n2", "n3", 1, f64::NAN).is_err());
}

#[test]
fn more_expensive_short_prefix_keeps_its_hop_budget() {
    let g = make_graph(
        4,
        &[
            (0, 1, "CALLS", 1.),
            (1, 2, "CALLS", 1.),
            (0, 2, "CALLS", 0.1),
            (2, 3, "CALLS", 1.),
        ],
    );
    assert_eq!(g.path(&request(0, 3, 2, true)).unwrap().hops, 2);
    assert_eq!(g.path(&request(0, 3, 3, true)).unwrap().hops, 3);
}

// Differential oracle deliberately uses no priority queue or dominance rule.
// Enumerate every directed walk up to the depth cap, including cycles.
fn brute(
    edges: &[(usize, usize, &str, f64)],
    at: usize,
    target: usize,
    depth: usize,
    weighted: bool,
) -> Option<u64> {
    if at == target {
        return Some(0);
    }
    if depth == 0 {
        return None;
    }
    edges
        .iter()
        .filter(|e| e.0 == at)
        .filter_map(|&(_, to, _, p)| {
            let cost = if weighted {
                ((1. - 3. * p.ln()) * 1e6).round() as u64
            } else {
                1_000_000
            };
            Some(cost + brute(edges, to, target, depth - 1, weighted)?)
        })
        .min()
}

#[test]
fn directed_search_matches_exhaustive_walks_under_hop_caps() {
    let mut seed = 7u32;
    for _ in 0..24 {
        let mut edges = vec![];
        for i in 0..6 {
            for j in 0..6 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if seed % 7 < 3 {
                    edges.push((
                        i,
                        j,
                        "CALLS",
                        [0.2, 0.5, 0.85, 1.][(seed >> 26) as usize % 4],
                    ));
                }
            }
        }
        let graph = make_graph(6, &edges);
        for a in 0..6 {
            for b in 0..6 {
                for depth in [1, 2, 4] {
                    for weighted in [false, true] {
                        let path = graph.path(&request(a, b, depth, weighted)).unwrap();
                        let want = brute(&edges, a, b, depth, weighted);
                        assert_eq!(
                            path.cost.map(|v| (v * 1e6).round() as u64),
                            want,
                            "{a}->{b} depth={depth} edges={edges:?}"
                        );
                        assert_eq!(path.found, want.is_some());
                        assert_eq!(path.edges.len(), path.hops);
                        assert!(path.hops <= depth);
                    }
                }
            }
        }
    }
}

#[test]
fn reopening_a_shorter_dfs_path_keeps_cycles_and_complete_budgeted_evidence() {
    let graph = make_graph(
        6,
        &[
            (0, 1, "CALLS", 1.),
            (1, 2, "CALLS", 1.),
            (2, 3, "CALLS", 1.),
            (3, 4, "CALLS", 1.),
            (4, 5, "CALLS", 1.),
            (0, 3, "CALLS", 0.8),
            (3, 2, "TESTS", 1.),
        ],
    );
    let mut q = QueryRequest {
        expand_hubs: false,
        query: String::new(),
        seeds: vec!["n0".into()],
        strategy: Strategy::Dfs,
        limit: 10,
        budget: 16384,
        filters: request(0, 3, 3, false).filters,
    };
    // Depth 5 discovers the tail twice through the very same evidence
    // sites when the shorter route reopens n3.
    for (strategy, depth) in [(Strategy::Dfs, 5), (Strategy::Dfs, 3), (Strategy::Bfs, 3)] {
        q.filters.depth = depth;
        q.strategy = strategy;
        q.budget = 16384;
        let all = graph.query(&q).unwrap();
        assert_eq!(all.nodes.len(), 6);
        assert_eq!(all.edges.len(), 7);
        assert_eq!(
            all.nodes
                .iter()
                .find(|v| v.node.label == "n3")
                .unwrap()
                .depth,
            1
        );
        assert_eq!(
            all.nodes
                .iter()
                .find(|v| v.node.label == "n5")
                .unwrap()
                .depth,
            3
        );
        for budget in (1024..4096).step_by(113) {
            q.budget = budget;
            let result = graph.query(&q).unwrap();
            assert!(serde_json::to_vec(&result).unwrap().len() <= budget);
            let ids: HashSet<_> = result.nodes.iter().map(|v| v.node.id.as_str()).collect();
            assert!(
                result
                    .edges
                    .iter()
                    .all(|e| ids.contains(e.source) && ids.contains(e.target))
            );
        }
    }
}

#[test]
fn focused_body_beats_a_long_catalogue_but_never_overrides_exact_seeds() {
    let mut graph = Graph::default();
    for (label, text) in [
        (
            "Catalogue",
            "permission expiry billing accounts retries ownership events audit logs",
        ),
        ("Access", "permission expiry"),
        ("Empty", ""),
    ] {
        let mut node = Entity::new(
            format!("section:guide.md#{label}"),
            "section",
            label,
            "guide.md",
            1,
        );
        node.text = text.to_string();
        graph.insert(node);
    }
    graph.finish();
    let mut q = QueryRequest {
        expand_hubs: false,
        query: "permission expiry".into(),
        seeds: vec![],
        strategy: Strategy::Bfs,
        limit: 3,
        budget: 8192,
        filters: request(0, 1, 1, false).filters,
    };
    assert_eq!(graph.query(&q).unwrap().seeds[0], "section:guide.md#Access");
    q.query = "Catalogue".into();
    assert_eq!(
        graph.query(&q).unwrap().seeds,
        ["section:guide.md#Catalogue"]
    );
    q.seeds = vec!["Empty".into()];
    assert_eq!(graph.query(&q).unwrap().seeds, ["section:guide.md#Empty"]);
}

#[test]
fn skip_incidental_hubs_but_allow_explicit_hub_seeds() {
    let mut edges = vec![(0, 1, "REFERENCES", 1.)];
    edges.extend((2..86).map(|i| (1, i, "CALLS", 1.)));
    let graph = make_graph(86, &edges);
    let mut q = QueryRequest {
        expand_hubs: false,
        query: "n0".into(),
        seeds: vec![],
        strategy: Strategy::Bfs,
        limit: 6,
        budget: 8192,
        filters: request(0, 3, 3, false).filters,
    };
    let capped = graph.query(&q).unwrap();
    assert_eq!(
        (capped.nodes.len(), capped.skipped_hubs, capped.truncated),
        (2, 1, true)
    );
    q.expand_hubs = true;
    assert_eq!(graph.query(&q).unwrap().nodes.len(), 6);
    q.expand_hubs = false;
    q.query = "n1".into();
    assert_eq!(graph.query(&q).unwrap().nodes.len(), 6);
    assert_eq!(graph.path(&request(0, 85, 2, false)).unwrap().hops, 2);
}

#[test]
fn repeated_sites_and_filtered_edges_do_not_turn_a_single_callee_into_a_hub() {
    let mut graph = make_graph(86, &[(0, 1, "CALLS", 1.)]);
    for i in 2..86 {
        graph.connect(1, 2, Evidence::new("CALLS", "src.rs", i, "site"));
        graph.connect(1, i, Evidence::new("USES_TYPE", "src.rs", i, "other"));
    }
    graph.finish();
    let mut q = QueryRequest {
        expand_hubs: false,
        query: "n0".into(),
        seeds: vec![],
        strategy: Strategy::Bfs,
        limit: 6,
        budget: 32768,
        filters: request(0, 3, 3, false).filters,
    };
    assert_eq!(graph.query(&q).unwrap().skipped_hubs, 1);
    q.filters.relations = vec!["CALLS".into()];
    let calls = graph.query(&q).unwrap();
    assert_eq!(
        (calls.nodes.len(), calls.edges.len(), calls.skipped_hubs),
        (3, 85, 0)
    );
}

#[test]
fn empty_and_isolated_graphs_remain_queryable() {
    for n in [0, 1, 3] {
        let graph = make_graph(n, &[]);
        for algorithm in [Algorithm::Leiden, Algorithm::Louvain] {
            let result = graph.communities(algorithm, 1., 0., 5, true).unwrap();
            assert_eq!(result.total, n);
            assert!(result.modularity.is_finite());
        }
    }
}
