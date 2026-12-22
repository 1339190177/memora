//! Compare semantic changes against one committed base, including shared architecture.
use super::{ArchitectureOptions, directory};
use crate::{ChangeSet, CodeIndex, GitRepo, Provenance, RevSymbol, RevisionGraph};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Serialize)]
pub struct ChangeImpact {
    pub reference: String,
    pub head: String,
    pub changed_files: BTreeSet<String>,
    pub changed_symbols: BTreeSet<String>,
    pub communities: BTreeSet<String>,
    pub direct_dependents: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct ChangeOverlap {
    pub left: String,
    pub right: String,
    pub shared_files: Vec<String>,
    pub shared_symbols: Vec<String>,
    pub shared_communities: Vec<String>,
    pub shared_dependents: Vec<String>,
    pub left_affects_right: Vec<String>,
    pub right_affects_left: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ChangeOverlapReport {
    pub base: String,
    pub topology_hash: String,
    pub changes: Vec<ChangeImpact>,
    pub overlaps: Vec<ChangeOverlap>,
    pub unreadable_base_sources: usize,
}

fn impact(
    reference: &str,
    diff: &ChangeSet,
    changed_files: &[crate::ChangedFile],
    graph: &RevisionGraph,
    community_by_module: &BTreeMap<&str, &str>,
) -> ChangeImpact {
    let mut paths: BTreeSet<String> = changed_files
        .iter()
        .flat_map(|file| std::iter::once(file.path.clone()).chain(file.old_path.clone()))
        .collect();
    let mut entities = BTreeSet::new();
    let by_id: HashMap<&str, &RevSymbol> =
        graph.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut by_location = HashMap::<(&str, usize, &str), Vec<&RevSymbol>>::new();
    for symbol in &graph.symbols {
        by_location
            .entry((&symbol.path, symbol.start, &symbol.kind))
            .or_default()
            .push(symbol);
    }
    for change in &diff.files {
        paths.insert(change.path.clone());
        if let Some(path) = &change.old_path {
            paths.insert(path.clone());
        }
        for entity in &change.changes {
            if let Some(id) = &entity.stable_id {
                entities.insert(id.clone());
            }
            // A rename or move carries a new stable ID in the diff. Recover
            // the old entity with the exact base path and declaration location.
            if let Some(line) = entity.before_start_line {
                let path = entity
                    .old_path
                    .as_deref()
                    .or(change.old_path.as_deref())
                    .unwrap_or(&change.path);
                if let Some(candidates) =
                    by_location.get(&(path, line, entity.symbol_kind.as_str()))
                {
                    let name = entity.old_name.as_deref().unwrap_or(&entity.name);
                    let matching = candidates
                        .iter()
                        .filter(|s| s.name == name || s.qualified == name)
                        .collect::<Vec<_>>();
                    if matching.len() == 1 {
                        entities.insert(matching[0].id.clone());
                    } else if candidates.len() == 1 {
                        entities.insert(candidates[0].id.clone());
                    }
                }
            }
        }
    }
    let communities = paths
        .iter()
        .filter_map(|path| {
            community_by_module
                .get(directory(path))
                .map(|id| (*id).to_owned())
        })
        .collect();
    // Includes exact/inferred callers, importers, type users and tests in
    // the base graph. Unknown external endpoints and heuristic similarity/cochange
    // observations are not dependency evidence.
    let direct_dependents = graph
        .relations
        .iter()
        .filter(|edge| {
            edge.provenance != Provenance::Ambiguous
                && crate::relations::known(&edge.kind)
                && !matches!(edge.kind.as_str(), "FILE_CHANGES_WITH" | "SIMILAR_TO")
                && (entities.contains(&edge.to_id)
                    || edge
                        .to_id
                        .strip_prefix("file:")
                        .is_some_and(|path| paths.contains(path)))
                && (by_id.contains_key(edge.from_id.as_str())
                    || edge
                        .from_id
                        .strip_prefix("file:")
                        .is_some_and(|path| graph.files.contains_key(path)))
        })
        .map(|edge| edge.from_id.clone())
        .collect();
    ChangeImpact {
        reference: reference.into(),
        head: diff.head.clone(),
        changed_files: paths,
        changed_symbols: entities,
        communities,
        direct_dependents,
    }
}

fn intersection(left: &BTreeSet<String>, right: &BTreeSet<String>) -> Vec<String> {
    left.intersection(right).cloned().collect()
}

fn affected(impact: &ChangeImpact, other: &ChangeImpact) -> Vec<String> {
    let other_changed = other
        .changed_symbols
        .iter()
        .cloned()
        .chain(
            other
                .changed_files
                .iter()
                .map(|path| format!("file:{path}")),
        )
        .collect();
    intersection(&impact.direct_dependents, &other_changed)
}

impl CodeIndex<'_> {
    /// Both (or all) heads are compared with the same immutable base. This is
    /// a review signal, independent of Git's eventual merge-conflict result.
    pub fn architecture_change_overlap(
        &self,
        base: &str,
        heads: &[String],
    ) -> Result<ChangeOverlapReport> {
        ensure!(
            (2..=16).contains(&heads.len()),
            "provide between 2 and 16 change heads"
        );
        let repo = GitRepo::open(self.project)?;
        let base = repo.resolve(base)?;
        let mut seen = BTreeSet::new();
        let references = heads;
        let heads: Vec<_> = references
            .iter()
            .map(|head| {
                let resolved = repo.resolve(head)?;
                ensure!(
                    resolved != base && seen.insert(resolved.clone()),
                    "change heads must be distinct from the base and each other"
                );
                ensure!(
                    repo.is_ancestor(&base, &resolved)?,
                    "base must be an ancestor of every change head"
                );

                Ok(resolved)
            })
            .collect::<Result<_>>()?;
        let diffs = references
            .iter()
            .zip(&heads)
            .map(|(reference, head)| {
                Ok((
                    reference,
                    self.diff_change(&base, head)?,
                    repo.changed_files(&base, head)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let graph = self.load_revision(&base)?;
        let architecture = self.architecture_graph(&graph, ArchitectureOptions::default())?;
        let mapping = architecture
            .modules
            .iter()
            .zip(&architecture.analysis.community_of)
            .map(|(module, &group)| {
                (
                    module.as_str(),
                    architecture.analysis.communities[group].id.as_str(),
                )
            })
            .collect();
        let mut changes = Vec::new();
        for (reference, diff, changed) in diffs {
            changes.push(impact(reference, &diff, &changed, &graph, &mapping));
        }
        let mut overlaps = Vec::new();
        for (i, left) in changes.iter().enumerate() {
            for right in &changes[i + 1..] {
                overlaps.push(ChangeOverlap {
                    left: left.head.clone(),
                    right: right.head.clone(),
                    shared_files: intersection(&left.changed_files, &right.changed_files),
                    shared_symbols: intersection(&left.changed_symbols, &right.changed_symbols),
                    shared_communities: intersection(&left.communities, &right.communities),
                    shared_dependents: intersection(
                        &left.direct_dependents,
                        &right.direct_dependents,
                    ),
                    left_affects_right: affected(left, right),
                    right_affects_left: affected(right, left),
                });
            }
        }
        Ok(ChangeOverlapReport {
            base,
            topology_hash: architecture.topology_hash,
            unreadable_base_sources: graph.unreadable_sources.len(),
            changes,
            overlaps,
        })
    }
}
