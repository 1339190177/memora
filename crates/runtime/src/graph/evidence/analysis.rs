//! Weighted undirected projection for partitioning only. Direction and source
//! locations on reported inter-community links come from the original graph.
use super::{Entity, Graph, Link};
use anyhow::{Result, ensure};
use rune_leiden::{Leiden, Louvain};
use serde::Serialize;
use std::cmp::Reverse;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Algorithm {
    Leiden,
    Louvain,
}

#[derive(Debug, Serialize)]
pub struct Community<'a> {
    pub id: usize,
    pub size: usize,
    pub hubs: Vec<&'a Entity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct Bridge<'a> {
    pub from_community: usize,
    pub to_community: usize,
    #[serde(flatten)]
    pub link: Link<'a>,
}

#[derive(Debug, Serialize)]
pub struct CommunityReport<'a> {
    pub algorithm: Algorithm,
    pub resolution: f64,
    pub modularity: f64,
    pub total: usize,
    pub communities: Vec<Community<'a>>,
    pub bridges: Vec<Bridge<'a>>,
}

impl Graph {
    pub fn communities(
        &self,
        algorithm: Algorithm,
        resolution: f64,
        min_confidence: f64,
        limit: usize,
        members: bool,
    ) -> Result<CommunityReport<'_>> {
        ensure!(
            resolution.is_finite() && resolution > 0.0 && resolution <= 100.0,
            "resolution must be in (0,100]"
        );
        ensure!(
            (0.0..=1.0).contains(&min_confidence),
            "min_confidence must be 0..1"
        );
        ensure!(limit > 0, "limit must be positive");
        let mut report = CommunityReport {
            algorithm,
            resolution,
            modularity: 0.0,
            total: 0,
            communities: vec![],
            bridges: vec![],
        };
        if self.nodes.is_empty() {
            return Ok(report);
        }
        let mut degree = vec![0; self.nodes.len()];
        let mut indices = Vec::new();
        let result = self.partition(algorithm, resolution, min_confidence, |i, src, dst| {
            degree[src] += 1;
            degree[dst] += 1;
            indices.push(i);
        })?;
        report.modularity = result.modularity;
        report.total = result.n_communities;
        let mut groups: Vec<_> = result.communities().into_iter().enumerate().collect();
        groups.sort_by_key(|(id, group)| (Reverse(group.len()), *id));
        for (id, mut group) in groups.into_iter().take(limit) {
            group.sort_by_key(|&i| (Reverse(degree[i]), i));
            report.communities.push(Community {
                id,
                size: group.len(),
                hubs: group.iter().take(5).map(|&i| &self.nodes[i]).collect(),
                members: if members {
                    group.iter().map(|&i| self.nodes[i].id.as_str()).collect()
                } else {
                    vec![]
                },
            });
        }
        let partition = &result.communities;
        indices.retain(|&i| {
            let edge = &self.edges[i];
            partition[edge.src] != partition[edge.dst]
        });
        // Prefer specific cross-file relationships over shared containers.
        indices.sort_by_key(|&i| {
            let e = &self.edges[i];
            (
                e.evidence.relation == "CONTAINS",
                self.nodes[e.src].source_file == self.nodes[e.dst].source_file,
                Reverse((e.evidence.confidence * 1000.0) as u64),
                i,
            )
        });
        report.bridges = indices
            .into_iter()
            .take(limit)
            .map(|i| Bridge {
                from_community: partition[self.edges[i].src],
                to_community: partition[self.edges[i].dst],
                link: self.link(i),
            })
            .collect();
        Ok(report)
    }

    pub(super) fn partition(
        &self,
        algorithm: Algorithm,
        resolution: f64,
        min_confidence: f64,
        mut observe: impl FnMut(usize, usize, usize),
    ) -> Result<rune_leiden::CommunityResult> {
        let mut edges = Vec::new();
        for (i, edge) in self.edges.iter().enumerate() {
            let weight = edge.evidence.confidence;
            if edge.src != edge.dst && weight > 0. && weight >= min_confidence {
                edges.push((edge.src, edge.dst, weight));
                observe(i, edge.src, edge.dst);
            }
        }
        Ok(match algorithm {
            Algorithm::Leiden => Leiden::new()
                .resolution(resolution)
                .random_seed(42)
                .try_fit(self.nodes.len(), &edges)?,
            Algorithm::Louvain => Louvain::new()
                .resolution(resolution)
                .random_seed(42)
                .try_fit(self.nodes.len(), &edges)?,
        })
    }
}
