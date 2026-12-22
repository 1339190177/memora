//! Project the resolved revision graph into directories and preserve community identity.
use super::{Adjacency, Architecture, Links, communities, connect_weighted};
use crate::{CodeIndex, GitRepo, Provenance, RevisionGraph};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArchitectureOptions {
    pub resolution: f64,
    pub ambiguous_scale: f64,
    pub exclude_hubs_percentile: Option<f64>,
}

impl Default for ArchitectureOptions {
    fn default() -> Self {
        Self {
            resolution: 1.0,
            ambiguous_scale: 0.5,
            exclude_hubs_percentile: None,
        }
    }
}

impl ArchitectureOptions {
    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            self.resolution.is_finite() && self.resolution > 0.0,
            "resolution must be positive and finite"
        );
        ensure!(
            (0.0..=1.0).contains(&self.ambiguous_scale),
            "ambiguous scale must be between 0 and 1"
        );
        ensure!(
            self.exclude_hubs_percentile
                .is_none_or(|p| (0.0..=100.0).contains(&p)),
            "hub percentile must be between 0 and 100"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchitectureReport {
    pub view: String,
    pub revision: String,
    pub options: ArchitectureOptions,
    pub topology_hash: String,
    pub cache_status: String,
    pub previous_revision: Option<String>,
    pub modules: Vec<String>,
    pub dependencies: Vec<Links>,
    pub analysis: Architecture,
    pub unreadable_sources: Vec<String>,
    pub ambiguous_relations: usize,
}

pub fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}

struct Projection {
    modules: Vec<String>,
    links: Vec<Links>,
    adjacency: Adjacency,
    ambiguous_relations: usize,
}

impl Projection {
    fn new(graph: &RevisionGraph, options: ArchitectureOptions, grouped: bool) -> Self {
        let modules: Vec<String> = graph
            .files
            .keys()
            .map(|path| directory(path).to_owned())
            .chain(graph.symbols.iter().map(|s| directory(&s.path).to_owned()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let positions: HashMap<&str, usize> = modules
            .iter()
            .map(String::as_str)
            .enumerate()
            .map(|(i, p)| (p, i))
            .collect();
        let mut links = vec![Links::default(); modules.len()];
        let mut ambiguous = BTreeMap::<(usize, usize), usize>::new();
        let mut ambiguous_relations = 0;
        let mut add = |from, to, count, uncertain| {
            if from != to && count != 0 {
                connect_weighted(&mut links, from, to, count);
                if uncertain != 0 {
                    ambiguous_relations += uncertain;
                    *ambiguous.entry((from, to)).or_default() += uncertain;
                }
            }
        };
        if grouped && let Some(chunks) = graph.relation_groups() {
            let file_modules = graph
                .files
                .keys()
                .map(|path| positions[directory(path)])
                .collect::<Vec<_>>();
            for chunk in chunks {
                for pair in &chunk.architecture {
                    add(
                        file_modules[pair.from],
                        file_modules[pair.to],
                        pair.count,
                        pair.ambiguous,
                    );
                }
            }
        } else {
            let symbols: HashMap<&str, usize> = graph
                .symbols
                .iter()
                .map(|s| (s.id.as_str(), positions[directory(&s.path)]))
                .collect();
            let endpoint = |id: &str| {
                if let Some(path) = id.strip_prefix("file:")
                    && graph.files.contains_key(path)
                {
                    return positions.get(directory(path)).copied();
                }
                symbols.get(id).copied()
            };
            for relation in &graph.relations {
                if matches!(relation.kind.as_str(), "CALLS" | "IMPORTS")
                    && let (Some(from), Some(to)) =
                        (endpoint(&relation.from_id), endpoint(&relation.to_id))
                {
                    add(
                        from,
                        to,
                        1,
                        usize::from(relation.provenance == Provenance::Ambiguous),
                    );
                }
            }
        }
        let mut adjacency = vec![BTreeMap::new(); modules.len()];
        for (from, edge) in links.iter().enumerate() {
            for (&to, &total) in &edge.outgoing {
                let uncertain = ambiguous.get(&(from, to)).copied().unwrap_or(0);
                let weight =
                    (total - uncertain) as f64 + uncertain as f64 * options.ambiguous_scale;
                if weight > 0.0 {
                    *adjacency[from].entry(to).or_default() += weight;
                    *adjacency[to].entry(from).or_default() += weight;
                }
            }
        }
        Self {
            modules,
            links,
            adjacency,
            ambiguous_relations,
        }
    }

    fn topology_hash(&self, options: ArchitectureOptions) -> Result<String> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"memora-architecture-v1");
        hash.update(&serde_json::to_vec(&options)?);
        // Include directed raw edges for diagnostics and the weighted undirected
        // topology used by the partitioner. Length-prefix names unambiguously.
        for (name, links) in self.modules.iter().zip(&self.links) {
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update(&(links.outgoing.len() as u64).to_le_bytes());
            for (&to, &weight) in &links.outgoing {
                hash.update(&(to as u64).to_le_bytes());
                hash.update(&(weight as u64).to_le_bytes());
            }
        }
        for edges in &self.adjacency {
            hash.update(&(edges.len() as u64).to_le_bytes());
            for (&to, &weight) in edges {
                hash.update(&(to as u64).to_le_bytes());
                hash.update(&weight.to_bits().to_le_bytes());
            }
        }
        Ok(hash.finalize().to_hex().to_string())
    }

    fn partition(&self, options: ArchitectureOptions) -> Vec<usize> {
        let Some(percentile) = options.exclude_hubs_percentile else {
            return communities(self.adjacency.clone(), options.resolution);
        };
        if self.adjacency.is_empty() {
            return Vec::new();
        }
        let mut degrees: Vec<_> = self.adjacency.iter().map(BTreeMap::len).collect();
        degrees.sort_unstable();
        let index = ((degrees.len() as f64 * percentile / 100.0).floor() as usize)
            .saturating_sub(1)
            .min(degrees.len() - 1);
        let threshold = degrees[index];
        let hubs: Vec<_> = self
            .adjacency
            .iter()
            .map(|edges| edges.len() > threshold)
            .collect();
        let filtered = self
            .adjacency
            .iter()
            .enumerate()
            .map(|(node, edges)| {
                edges
                    .iter()
                    .filter(|(target, _)| !hubs[node] && !hubs[**target])
                    .map(|(&target, &weight)| (target, weight))
                    .collect()
            })
            .collect();
        let mut membership = communities(filtered, options.resolution);
        // Reattach hubs to their strongest non-hub community. A leaf connected
        // only through excluded hubs then follows the strongest attached hub.
        let vote = |node: usize, membership: &[usize], eligible: &dyn Fn(usize) -> bool| {
            let mut weights = BTreeMap::<usize, f64>::new();
            for (&target, &weight) in &self.adjacency[node] {
                if eligible(target) {
                    *weights.entry(membership[target]).or_default() += weight;
                }
            }
            weights
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(id, _)| id)
        };
        for (node, &excluded) in hubs.iter().enumerate() {
            if excluded && let Some(group) = vote(node, &membership, &|other| !hubs[other]) {
                membership[node] = group;
            }
        }
        for node in 0..membership.len() {
            if !hubs[node]
                && !self.adjacency[node].is_empty()
                && self.adjacency[node].keys().all(|&other| hubs[other])
                && let Some(group) = vote(node, &membership, &|other| hubs[other])
            {
                membership[node] = group;
            }
        }
        membership
    }
}

fn dense<T: Ord + Clone>(groups: &[T]) -> (Vec<usize>, Vec<T>) {
    let mut index = BTreeMap::new();
    let mut ids = Vec::new();
    let membership = groups
        .iter()
        .map(|group| {
            *index.entry(group.clone()).or_insert_with(|| {
                let next = ids.len();
                ids.push(group.clone());
                next
            })
        })
        .collect();
    (membership, ids)
}

// Assign persistent community IDs by one-to-one overlap with the parent
// projection. Fresh communities are content-addressed by their sorted members.
fn community_ids(
    modules: &[String],
    partition: &[usize],
    prior: Option<&Partition>,
) -> Vec<String> {
    let count = partition.iter().max().map_or(0, |id| id + 1);
    let mut members = vec![Vec::new(); count];
    let mut overlaps = BTreeMap::<(usize, &str), usize>::new();
    for (module, &group) in modules.iter().zip(partition) {
        members[group].push(module.as_str());
        if let Some(id) = prior.and_then(|old| old.membership.get(module)) {
            *overlaps.entry((group, id)).or_default() += 1;
        }
    }
    let mut proposals: Vec<_> = overlaps.into_iter().collect();
    proposals.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.1.cmp(b.0.1))
            .then_with(|| a.0.0.cmp(&b.0.0))
    });
    let mut ids = vec![String::new(); count];
    let mut used = BTreeSet::new();
    for ((group, id), _) in proposals {
        if ids[group].is_empty() && used.insert(id.to_owned()) {
            ids[group] = id.to_owned();
        }
    }
    for (group, items) in members.iter().enumerate() {
        if !ids[group].is_empty() {
            continue;
        }
        let mut hash = blake3::Hasher::new();
        for item in items {
            hash.update(&(item.len() as u64).to_le_bytes());
            hash.update(item.as_bytes());
        }
        let stem = format!("community-{}", hash.finalize().to_hex());
        let mut id = stem.clone();
        let mut suffix = 0;
        while !used.insert(id.clone()) {
            suffix += 1;
            id = format!("{stem}-{suffix}");
        }
        ids[group] = id;
    }
    ids
}

#[derive(Serialize, Deserialize)]
struct Partition {
    topology: String,
    membership: BTreeMap<String, String>,
    graph_key: [u8; 32],
    report: ArchitectureReport,
}

impl Partition {
    fn from_report(report: &ArchitectureReport, graph_key: [u8; 32]) -> Self {
        Self {
            topology: report.topology_hash.clone(),
            graph_key,
            report: report.clone(),
            membership: report
                .modules
                .iter()
                .zip(&report.analysis.community_of)
                .map(|(module, &group)| {
                    (
                        module.clone(),
                        report.analysis.communities[group].id.clone(),
                    )
                })
                .collect(),
        }
    }

    fn matching(&self, modules: &[String], topology: &str) -> Option<(Vec<usize>, Vec<String>)> {
        if self.topology != topology || self.membership.len() != modules.len() {
            return None;
        }
        let groups = modules
            .iter()
            .map(|name| {
                self.membership
                    .get(name)
                    .filter(|id| !id.is_empty())
                    .cloned()
            })
            .collect::<Option<Vec<_>>>()?;
        Some(dense(&groups))
    }
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS code_architecture_cache(
  project TEXT NOT NULL, revision TEXT NOT NULL, options TEXT NOT NULL, partition TEXT NOT NULL,
  PRIMARY KEY(project, revision, options))";

fn valid_id(id: &str) -> bool {
    let Some(value) = id.strip_prefix("community-") else {
        return false;
    };
    let (hex, suffix) = value
        .split_once('-')
        .map_or((value, None), |(head, tail)| (head, Some(tail)));
    hex.len() == 64
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        && suffix.is_none_or(|value| {
            !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn cached(db: &Connection, project: &str, revision: &str, key: &str) -> Option<Partition> {
    let value: String = db.query_row(
        "SELECT partition FROM code_architecture_cache WHERE project=? AND revision=? AND options=? AND length(partition)<=16777216",
        params![project, revision, key], |row| row.get(0),
    ).optional().ok().flatten()?;
    let entry: Partition = serde_json::from_str(&value).ok()?;
    (entry.topology.len() == 64
        && entry.topology.bytes().all(|byte| byte.is_ascii_hexdigit())
        && entry.report.topology_hash == entry.topology
        && entry.membership.values().all(|id| valid_id(id)))
    .then_some(entry)
}

fn option_key(options: ArchitectureOptions, rules: &crate::RevisionPathRules) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-architecture-cache-v2");
    hash.update(&crate::blob::version());
    hash.update(include_bytes!("../architecture.rs"));
    hash.update(include_bytes!("projection.rs"));
    hash.update(rules.fingerprint());
    hash.update(&serde_json::to_vec(&options)?);
    Ok(hash.finalize().to_hex().to_string())
}

impl Partition {
    fn verified_report(
        self,
        key: [u8; 32],
        revision: &str,
        options: ArchitectureOptions,
    ) -> Option<ArchitectureReport> {
        let report = self.report;
        let count = report.modules.len();
        let groups = &report.analysis.communities;
        if self.graph_key != key
            || report.revision != revision
            || report.options != options
            || report.dependencies.len() != count
            || report.analysis.community_of.len() != count
            || groups
                .iter()
                .any(|group| group.members.is_empty() || group.hub >= count || !valid_id(&group.id))
            || report
                .analysis
                .community_of
                .iter()
                .any(|&group| group >= groups.len())
            || groups.iter().enumerate().any(|(group, members)| {
                members
                    .members
                    .iter()
                    .any(|&node| node >= count || report.analysis.community_of[node] != group)
            })
            || report.dependencies.iter().any(|links| {
                links
                    .incoming
                    .keys()
                    .chain(links.outgoing.keys())
                    .any(|&node| node >= count)
            })
            || report.analysis.hubs.iter().any(|&node| node >= count)
            || report.analysis.cycles.iter().any(|cycle| {
                cycle
                    .members
                    .iter()
                    .chain(&cycle.path)
                    .any(|&node| node >= count)
            })
        {
            return None;
        }
        let mut report = report;
        report.cache_status = "hit".into();
        Some(report)
    }
}

impl CodeIndex<'_> {
    pub fn architecture_revision(
        &self,
        revision: &str,
        options: ArchitectureOptions,
    ) -> Result<ArchitectureReport> {
        options.validate()?;
        let mut timer = crate::IndexTimer::start();
        let repo = GitRepo::open(self.project)?;
        let revision = repo.resolve(revision)?;
        let key = option_key(options, &self.revision_paths)?;
        let graph_key = crate::revision_cache::cache_key(
            &repo,
            &repo.tree_id(&revision)?,
            &self.revision_paths,
            crate::revision::RevisionDepth::Resolved,
        )?;
        if let Some(report) = cached(self.db, self.project, &revision, &key)
            .and_then(|row| row.verified_report(graph_key, &revision, options))
        {
            timer.record("architecture.cache", "hit", report.modules.len(), 0);
            return Ok(report);
        }
        timer.record("architecture.cache", "miss", 0, 0);
        let graph = self.load_revision(&revision)?;
        self.architecture_graph(&graph, options)
    }

    /// Analyze the very same resolved graph already loaded by a consumer, such
    /// as Graph Studio. A topology change recomputes the deterministic partition;
    /// an unchanged topology reuses membership. Current edge counts are preserved.
    pub fn architecture_graph(
        &self,
        graph: &RevisionGraph,
        options: ArchitectureOptions,
    ) -> Result<ArchitectureReport> {
        self.architecture_graph_inner(graph, options, false)
    }

    /// Graph Studio supplies a loaded, immutable revision snapshot. Its
    /// authenticated per-source counts can be merged directly into modules.
    pub fn architecture_graph_for_studio(
        &self,
        graph: &RevisionGraph,
        options: ArchitectureOptions,
    ) -> Result<ArchitectureReport> {
        self.architecture_graph_inner(graph, options, true)
    }

    fn architecture_graph_inner(
        &self,
        graph: &RevisionGraph,
        options: ArchitectureOptions,
        grouped: bool,
    ) -> Result<ArchitectureReport> {
        options.validate()?;
        let mut timer = crate::IndexTimer::start();
        let projection = Projection::new(graph, options, grouped);
        let topology_hash = projection.topology_hash(options)?;
        timer.lap("architecture.projection", projection.modules.len());
        let key = option_key(options, &self.revision_paths)?;
        let repo = GitRepo::open(self.project)?;
        let commit = repo.commit(&graph.rev)?;
        let graph_key = crate::revision_cache::cache_key(
            &repo,
            &repo.tree_id(&commit.id)?,
            &self.revision_paths,
            crate::revision::RevisionDepth::Resolved,
        )?;
        let cache_ready = self.db.execute_batch(SCHEMA).is_ok();
        let same = cache_ready
            .then(|| cached(self.db, self.project, &graph.rev, &key))
            .flatten();
        let parent = commit.parents.into_iter().next();
        let prior = if let Some((rev, row)) = parent.as_ref().and_then(|rev| cached(self.db, self.project, rev, &key).map(|row| (rev.clone(), row))) {
            Some((rev, row))
        } else if cache_ready && self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_architecture_cache WHERE project=? AND options=? AND revision<>?)",
            params![self.project, key, graph.rev], |row| row.get::<_, bool>(0)
        ).unwrap_or(false) {
            // A user may open the next Graph Studio snapshot after several
            // commits. Follow a bounded first-parent lineage, never an unrelated
            // branch or the last revision merely viewed in the UI.
            repo.first_parent_history(&graph.rev, 128)?.into_iter().skip(1)
                .find_map(|rev| cached(self.db, self.project, &rev, &key).map(|row| (rev, row)))
        } else { None };
        let (prior_revision, previous) =
            prior.map_or((None, None), |(rev, row)| (Some(rev), Some(row)));
        let (membership, ids, cache_status, previous_revision) = if let Some((membership, ids)) =
            same.as_ref()
                .filter(|row| row.graph_key == graph_key)
                .and_then(|row| row.matching(&projection.modules, &topology_hash))
        {
            (
                membership,
                ids,
                "hit",
                same.as_ref()
                    .and_then(|row| row.report.previous_revision.clone()),
            )
        } else if let Some((membership, ids)) = previous
            .as_ref()
            .and_then(|row| row.matching(&projection.modules, &topology_hash))
        {
            (membership, ids, "topology_reused", prior_revision)
        } else {
            let (membership, _) = dense(&projection.partition(options));
            let ids = community_ids(&projection.modules, &membership, previous.as_ref());
            (
                membership,
                ids,
                if previous.is_some() {
                    "repartitioned"
                } else {
                    "computed"
                },
                prior_revision,
            )
        };
        timer.record(
            "architecture.partition",
            cache_status,
            projection.modules.len(),
            0,
        );
        let analysis = Architecture::from_partition(&projection.links, membership, ids);
        timer.lap("architecture.summary", analysis.communities.len());
        let report = ArchitectureReport {
            view: "committed_tree".into(),
            revision: graph.rev.clone(),
            options,
            topology_hash,
            cache_status: cache_status.into(),
            previous_revision,
            modules: projection.modules,
            dependencies: projection.links,
            analysis,
            unreadable_sources: graph.unreadable_sources.clone(),
            ambiguous_relations: projection.ambiguous_relations,
        };
        if cache_ready
            && let Ok(payload) = serde_json::to_string(&Partition::from_report(&report, graph_key))
            && payload.len() <= 16 * 1024 * 1024
        {
            let _ = self.db.execute(
                "INSERT OR REPLACE INTO code_architecture_cache(project,revision,options,partition) VALUES(?,?,?,?)",
                params![self.project, report.revision, key, payload],
            );
            let _ = self.db.execute(
                "DELETE FROM code_architecture_cache WHERE project=? AND rowid NOT IN (SELECT rowid FROM code_architecture_cache WHERE project=? ORDER BY rowid DESC LIMIT 64)",
                params![self.project, self.project],
            );
        }
        timer.lap("architecture.persist", report.analysis.communities.len());
        Ok(report)
    }
}
