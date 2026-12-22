//! Deterministic revision-bound architecture reports and community wiki pages.
use super::ArchitectureReport;
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write};

#[derive(Serialize)]
pub struct CommunitySummary<'a> {
    pub id: &'a str,
    pub hub: &'a str,
    pub modules: usize,
    pub internal_relations: usize,
    pub boundary_relations: usize,
}

#[derive(Serialize)]
pub struct ArchitectureSummary<'a> {
    pub revision: &'a str,
    pub topology_hash: &'a str,
    pub cache_status: &'a str,
    pub previous_revision: Option<&'a str>,
    pub modules: usize,
    pub communities: usize,
    pub dependency_cycles: usize,
    pub unreadable_sources: usize,
    pub ambiguous_relations: usize,
    pub largest_communities: Vec<CommunitySummary<'a>>,
    pub hubs: Vec<&'a str>,
    pub cycle_witnesses: Vec<Vec<&'a str>>,
}

#[derive(Serialize)]
pub struct CommunityDetail<'a> {
    pub revision: &'a str,
    pub id: &'a str,
    pub hub: &'a str,
    pub members_total: usize,
    pub members: Vec<&'a str>,
    pub boundaries_total: usize,
    pub boundaries: Vec<CommunityBoundary<'a>>,
}

#[derive(Serialize)]
pub struct CommunityBoundary<'a> {
    pub id: &'a str,
    pub hub: &'a str,
    pub direction: &'static str,
    pub relations: usize,
}

impl ArchitectureReport {
    pub fn community(&self, id: &str, limit: usize) -> anyhow::Result<CommunityDetail<'_>> {
        let (index, community) = self
            .analysis
            .communities
            .iter()
            .enumerate()
            .find(|(_, community)| community.id == id)
            .ok_or_else(|| anyhow::anyhow!("community not found in revision"))?;
        let mut boundaries = Vec::new();
        for ((from, to), weight) in self.community_edges() {
            let (other, direction) = if from == index {
                (to, "outgoing")
            } else if to == index {
                (from, "incoming")
            } else {
                continue;
            };
            let other = &self.analysis.communities[other];
            boundaries.push(CommunityBoundary {
                id: &other.id,
                hub: &self.modules[other.hub],
                direction,
                relations: weight,
            });
        }
        boundaries.sort_by_key(|edge| (std::cmp::Reverse(edge.relations), edge.id, edge.direction));
        let boundaries_total = boundaries.len();
        boundaries.truncate(limit);
        Ok(CommunityDetail {
            revision: &self.revision,
            id: &community.id,
            hub: &self.modules[community.hub],
            members_total: community.members.len(),
            members: community
                .members
                .iter()
                .take(limit)
                .map(|&node| self.modules[node].as_str())
                .collect(),
            boundaries_total,
            boundaries,
        })
    }

    pub fn summary(&self, limit: usize) -> ArchitectureSummary<'_> {
        let mut communities = self.analysis.communities.iter().collect::<Vec<_>>();
        communities.sort_by_key(|c| (std::cmp::Reverse(c.members.len()), c.id.as_str()));
        ArchitectureSummary {
            revision: &self.revision,
            topology_hash: &self.topology_hash,
            cache_status: &self.cache_status,
            previous_revision: self.previous_revision.as_deref(),
            modules: self.modules.len(),
            communities: communities.len(),
            dependency_cycles: self.analysis.cycles.len(),
            unreadable_sources: self.unreadable_sources.len(),
            ambiguous_relations: self.ambiguous_relations,
            largest_communities: communities
                .into_iter()
                .take(limit)
                .map(|c| CommunitySummary {
                    id: &c.id,
                    hub: &self.modules[c.hub],
                    modules: c.members.len(),
                    internal_relations: c.internal_weight,
                    boundary_relations: c.external_weight,
                })
                .collect(),
            hubs: self
                .analysis
                .hubs
                .iter()
                .take(limit)
                .map(|&i| self.modules[i].as_str())
                .collect(),
            cycle_witnesses: self
                .analysis
                .cycles
                .iter()
                .take(limit)
                .map(|c| c.path.iter().map(|&i| self.modules[i].as_str()).collect())
                .collect(),
        }
    }

    fn community_edges(&self) -> BTreeMap<(usize, usize), usize> {
        let mut result = BTreeMap::new();
        for (node, links) in self.dependencies.iter().enumerate() {
            let from = self.analysis.community_of[node];
            for (&target, &weight) in &links.outgoing {
                let to = self.analysis.community_of[target];
                if from != to {
                    *result.entry((from, to)).or_default() += weight;
                }
            }
        }
        result
    }

    fn header(&self) -> String {
        format!(
            "# Architecture\n\nRevision: `{}`\n\n{} directories, {} communities, {} cycle groups. {} ambiguous call/import relations. {} unreadable sources.\n\nCommunities are inferred from resolved calls and imports. They describe structural coupling; review boundaries against the source.\n\n",
            self.revision,
            self.modules.len(),
            self.analysis.communities.len(),
            self.analysis.cycles.len(),
            self.ambiguous_relations,
            self.unreadable_sources.len()
        )
    }

    pub fn markdown(&self, wiki: bool) -> String {
        let mut text = self.header();
        let edges = self.community_edges();
        // Limit the diagram to the strongest cross-community links. The table
        // and individual pages retain every community and its membership.
        let mut ordered = edges.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|(pair, weight)| (std::cmp::Reverse(**weight), **pair));
        if !ordered.is_empty() {
            text.push_str("## Strongest community dependencies\n\n```mermaid\nflowchart LR\n");
            let mut nodes = std::collections::BTreeSet::new();
            for (&(from, to), _) in ordered.iter().take(40).copied() {
                nodes.extend([from, to]);
            }
            for node in nodes {
                let module = &self.modules[self.analysis.communities[node].hub];
                let label = module.replace(['"', '<', '>', '\\', '\n', '\r'], "_");
                let _ = writeln!(text, "  c{node}[\"{label}\"]");
            }
            for (&(from, to), &weight) in ordered.into_iter().take(40) {
                let _ = writeln!(text, "  c{from} -->|{weight}| c{to}");
            }
            text.push_str("```\n\n");
        }
        text.push_str("## Communities\n\n");
        let mut communities = self.analysis.communities.iter().collect::<Vec<_>>();
        communities.sort_by_key(|c| (std::cmp::Reverse(c.members.len()), c.id.as_str()));
        for community in communities {
            let label = inline(&self.modules[community.hub]);
            if wiki {
                let _ = writeln!(
                    text,
                    "- [{}]({}.md) · {} directories, {} internal / {} boundary relations",
                    label.replace(['[', ']'], "_"),
                    community.id,
                    community.members.len(),
                    community.internal_weight,
                    community.external_weight
                );
            } else {
                let _ = writeln!(
                    text,
                    "- **{}** · {} directories, {} internal / {} boundary relations",
                    label,
                    community.members.len(),
                    community.internal_weight,
                    community.external_weight
                );
                for &member in &community.members {
                    let _ = writeln!(text, "  - `{}`", inline(&self.modules[member]));
                }
            }
        }
        text.push_str("\n## Directory dependency cycles\n\n");
        for cycle in &self.analysis.cycles {
            let path = cycle
                .path
                .iter()
                .map(|&member| inline(&self.modules[member]))
                .collect::<Vec<_>>();
            let _ = writeln!(
                text,
                "- {} ({} directories)",
                path.join(" → "),
                cycle.members.len()
            );
        }
        text
    }

    pub fn wiki_pages(&self) -> Vec<(String, String)> {
        let mut pages = vec![("index.md".into(), self.markdown(true))];
        let edges = self.community_edges();
        for (index, community) in self.analysis.communities.iter().enumerate() {
            let mut text = format!(
                "# {}\n\n[Architecture index](index.md) · Revision `{}`\n\n## Member directories\n\n",
                inline(&self.modules[community.hub]),
                self.revision
            );
            for &node in &community.members {
                let _ = writeln!(text, "- `{}`", inline(&self.modules[node]));
            }
            text.push_str("\n## Community dependencies\n\n");
            for (&(from, to), &weight) in &edges {
                let (other, direction) = if from == index {
                    (to, "depends on")
                } else if to == index {
                    (from, "used by")
                } else {
                    continue;
                };
                let other = &self.analysis.communities[other];
                let _ = writeln!(
                    text,
                    "- {} [{}]({}.md) · {} relations",
                    direction,
                    inline(&self.modules[other.hub]).replace(['[', ']'], "_"),
                    other.id,
                    weight
                );
            }
            pages.push((format!("{}.md", community.id), text));
        }
        pages
    }
}

fn inline(value: &str) -> String {
    value.replace(['`', '\n', '\r'], "_")
}
