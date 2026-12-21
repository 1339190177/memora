//! Entity-level semantic diff between two revision graphs.
use crate::{
    git::GitRepo,
    provenance::Provenance,
    revision::{RevSymbol, RevisionGraph},
};
use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, Serialize)]
pub struct EntityChange {
    #[serde(rename = "type")]
    pub kind: String,
    pub symbol_kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_signature: Option<String>,
    pub before_start_line: Option<usize>,
    pub after_start_line: Option<usize>,
    pub dependents_count: usize,
    pub dependents_evidence: String,
    pub provenance: Provenance,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stable_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    pub changes: Vec<EntityChange>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ChangeSet {
    pub base: String,
    pub head: String,
    pub files: Vec<FileChange>,
    pub risk: RiskScore,
    pub provenance: ProvenanceBreakdown,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ProvenanceBreakdown {
    pub extracted: usize,
    pub inferred: usize,
    pub ambiguous: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct RiskScore {
    pub level: String,
    pub score: u32,
    pub factors: Vec<String>,
}

pub fn diff_refs(
    db: Option<&Connection>,
    repo: &GitRepo,
    base: &str,
    head: &str,
) -> Result<ChangeSet> {
    let changed = repo.changed_files(base, head)?;
    let cached = |revision| {
        db.and_then(|db| {
            crate::revision_cache::read_for_diff(db, repo, revision)
                .ok()
                .flatten()
        })
    };
    let (before, after) = match (cached(base), cached(head)) {
        (Some(before), Some(after)) => (before, after),
        (Some(before), None) => (before, RevisionGraph::load_cached(repo, head, db)?),
        (None, Some(after)) => (RevisionGraph::load_cached(repo, base, db)?, after),
        (None, None) => {
            let mut before = RevisionGraph::load_unresolved_cached(repo, base, db, None)?;
            let mut dirty = BTreeSet::new();
            for file in &changed {
                dirty.insert(file.path.clone());
                if let Some(old) = &file.old_path {
                    dirty.insert(old.clone());
                }
            }
            let mut after = RevisionGraph::load_reusing(repo, head, db, &before, &dirty)?;
            std::thread::scope(|scope| {
                let left = scope.spawn(|| before.resolve_links());
                let right = scope.spawn(|| after.resolve_links());
                left.join().unwrap()?;
                right.join().unwrap()?;
                Ok::<_, anyhow::Error>(())
            })?;
            (before, after)
        }
    };
    Ok(compare(&before, &after, &changed))
}

pub fn diff_root(db: Option<&Connection>, repo: &GitRepo, head: &str) -> Result<ChangeSet> {
    let after = match db.and_then(|db| {
        crate::revision_cache::read_for_diff(db, repo, head)
            .ok()
            .flatten()
    }) {
        Some(graph) => graph,
        None => RevisionGraph::load_cached(repo, head, db)?,
    };
    let before = RevisionGraph {
        rev: String::new(),
        ..RevisionGraph::default()
    };
    let changed = after
        .files
        .keys()
        .map(|path| crate::git::ChangedFile {
            status: "A".into(),
            path: path.clone(),
            old_path: None,
        })
        .collect::<Vec<_>>();
    Ok(compare(&before, &after, &changed))
}

pub fn compare(
    before: &RevisionGraph,
    after: &RevisionGraph,
    changed: &[crate::git::ChangedFile],
) -> ChangeSet {
    let before_dependents = dependents_index(before);
    let after_dependents = dependents_index(after);
    let mut before_by_path: BTreeMap<&str, Vec<&RevSymbol>> = BTreeMap::new();
    let mut after_by_path: BTreeMap<&str, Vec<&RevSymbol>> = BTreeMap::new();
    for symbol in &before.symbols {
        before_by_path
            .entry(symbol.path.as_str())
            .or_default()
            .push(symbol);
    }
    for symbol in &after.symbols {
        after_by_path
            .entry(symbol.path.as_str())
            .or_default()
            .push(symbol);
    }

    let mut files = Vec::new();
    let mut leftover_removed: Vec<&RevSymbol> = Vec::new();
    let mut leftover_added: Vec<&RevSymbol> = Vec::new();
    let mut seen_paths = BTreeSet::new();

    let mut paths: BTreeSet<&str> = BTreeSet::new();
    paths.extend(before_by_path.keys().copied());
    paths.extend(after_by_path.keys().copied());
    for file in changed {
        paths.insert(file.path.as_str());
        if let Some(old) = &file.old_path {
            paths.insert(old.as_str());
        }
    }

    for path in paths {
        seen_paths.insert(path.to_owned());
        let old = before_by_path.get(path).cloned().unwrap_or_default();
        let new = after_by_path.get(path).cloned().unwrap_or_default();
        if old.is_empty() && new.is_empty() {
            continue;
        }
        let (mut changes, removed, added) = compare_file(&old, &new);
        leftover_removed.extend(removed);
        leftover_added.extend(added);
        attach_dependents(&mut changes, &after_dependents, &before_dependents);
        if changes.is_empty() {
            continue;
        }
        let status = changed
            .iter()
            .find(|f| f.path == path || f.old_path.as_deref() == Some(path))
            .map(|f| f.status.clone())
            .unwrap_or_else(|| "M".into());
        files.push(FileChange {
            path: path.to_owned(),
            old_path: None,
            status,
            changes,
        });
    }

    reconcile_moves(
        &mut leftover_removed,
        &mut leftover_added,
        &mut files,
        &after_dependents,
        &before_dependents,
    );

    files.retain(|f| !f.changes.is_empty());
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let provenance = breakdown(&files);
    let risk = score_risk(&files);
    let _ = seen_paths;
    ChangeSet {
        base: before.rev.clone(),
        head: after.rev.clone(),
        files,
        risk,
        provenance,
    }
}

fn compare_file<'a>(
    before: &[&'a RevSymbol],
    after: &[&'a RevSymbol],
) -> (Vec<EntityChange>, Vec<&'a RevSymbol>, Vec<&'a RevSymbol>) {
    let mut before_by_id: HashMap<&str, &RevSymbol> = HashMap::new();
    let mut after_by_id: HashMap<&str, &RevSymbol> = HashMap::new();
    for symbol in before {
        before_by_id.insert(symbol.id.as_str(), *symbol);
    }
    for symbol in after {
        after_by_id.insert(symbol.id.as_str(), *symbol);
    }
    let mut changes = Vec::new();
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for (id, old) in &before_by_id {
        match after_by_id.get(id) {
            Some(new) => {
                if old.signature != new.signature {
                    changes.push(change(
                        "signature_changed",
                        old,
                        new,
                        Provenance::Extracted,
                        1.0,
                    ));
                } else if old.body_hash != new.body_hash {
                    changes.push(change("body_changed", old, new, Provenance::Extracted, 1.0));
                }
            }
            None => removed.push(*old),
        }
    }
    for (id, new) in &after_by_id {
        if !before_by_id.contains_key(id) {
            added.push(*new);
        }
    }
    // Within-file rename: same kind and masked body hash, unique in both directions.
    let mut used_added = HashSet::new();
    let mut still_removed = Vec::new();
    for old in &removed {
        let matches: Vec<_> = added
            .iter()
            .copied()
            .filter(|new| {
                !used_added.contains(new.id.as_str())
                    && new.kind == old.kind
                    && new.body_hash == old.body_hash
                    && new.name != old.name
            })
            .collect();
        let reverse = matches.first().map_or(0, |new| {
            removed
                .iter()
                .filter(|candidate| {
                    candidate.kind == new.kind
                        && candidate.body_hash == new.body_hash
                        && candidate.name != new.name
                })
                .count()
        });
        if matches.len() == 1 && reverse == 1 {
            let new = matches[0];
            used_added.insert(new.id.as_str());
            let mut item = change("renamed", old, new, Provenance::Extracted, 0.96);
            item.old_name = Some(display_name(old));
            item.new_name = Some(display_name(new));
            item.name = display_name(new);
            changes.push(item);
        } else {
            still_removed.push(*old);
        }
    }
    let still_added = added
        .into_iter()
        .filter(|s| !used_added.contains(s.id.as_str()))
        .collect::<Vec<_>>();
    for old in &still_removed {
        changes.push(removed_change(old));
    }
    for new in &still_added {
        changes.push(added_change(new));
    }
    // Keep leftovers for cross-file move matching; drop the added/removed we
    // already emitted so the later pass can replace unique moves.
    let leftover_removed = still_removed;
    let leftover_added = still_added;
    // Remove the added/removed placeholders; moves will re-add unmatched ones.
    changes.retain(|c| c.kind != "added" && c.kind != "removed");
    (changes, leftover_removed, leftover_added)
}

fn reconcile_moves(
    removed: &mut Vec<&RevSymbol>,
    added: &mut Vec<&RevSymbol>,
    files: &mut Vec<FileChange>,
    after: &Dependents<'_>,
    before: &Dependents<'_>,
) {
    let mut used_added = HashSet::new();
    let mut used_removed = HashSet::new();
    for old in removed.iter() {
        let matches: Vec<_> = added
            .iter()
            .copied()
            .filter(|new| {
                !used_added.contains(new.id.as_str())
                    && new.path != old.path
                    && new.kind == old.kind
                    && !old.body_hash.is_empty()
                    && new.body_hash == old.body_hash
            })
            .collect();
        let reverse = matches.first().map_or(0, |new| {
            removed
                .iter()
                .filter(|candidate| {
                    !used_removed.contains(&candidate.id)
                        && candidate.path != new.path
                        && candidate.kind == new.kind
                        && !candidate.body_hash.is_empty()
                        && candidate.body_hash == new.body_hash
                })
                .count()
        });
        if matches.len() == 1 && reverse == 1 {
            let new = matches[0];
            used_added.insert(new.id.clone());
            used_removed.insert(old.id.clone());
            let mut item = change("moved", old, new, Provenance::Inferred, 0.93);
            item.old_path = Some(old.path.clone());
            item.new_path = Some(new.path.clone());
            if old.name != new.name {
                item.old_name = Some(display_name(old));
                item.new_name = Some(display_name(new));
            }
            attach_one(&mut item, after, before);
            push_change(files, &new.path, item);
        }
    }
    for old in removed.iter() {
        if used_removed.contains(&old.id) {
            continue;
        }
        let mut item = removed_change(old);
        attach_one(&mut item, after, before);
        push_change(files, &old.path, item);
    }
    for new in added.iter() {
        if used_added.contains(&new.id) {
            continue;
        }
        let mut item = added_change(new);
        attach_one(&mut item, after, before);
        push_change(files, &new.path, item);
    }
}

fn display_name(symbol: &RevSymbol) -> String {
    if symbol.qualified.is_empty() || symbol.qualified == symbol.name {
        return symbol.name.clone();
    }
    match symbol.language.as_str() {
        "javascript" | "typescript" | "python" => symbol.qualified.replace("::", "."),
        _ => symbol.qualified.clone(),
    }
}

fn push_change(files: &mut Vec<FileChange>, path: &str, change: EntityChange) {
    if let Some(file) = files.iter_mut().find(|f| f.path == path) {
        file.changes.push(change);
        return;
    }
    files.push(FileChange {
        path: path.to_owned(),
        old_path: change.old_path.clone(),
        status: "M".into(),
        changes: vec![change],
    });
}

fn change(
    kind: &str,
    old: &RevSymbol,
    new: &RevSymbol,
    provenance: Provenance,
    confidence: f64,
) -> EntityChange {
    EntityChange {
        kind: kind.into(),
        symbol_kind: new.kind.clone(),
        name: display_name(new),
        old_name: None,
        new_name: None,
        old_path: None,
        new_path: None,
        old_signature: (kind == "signature_changed").then(|| old.signature.clone()),
        new_signature: (kind == "signature_changed").then(|| new.signature.clone()),
        before_start_line: Some(old.start),
        after_start_line: Some(new.start),
        dependents_count: 0,
        dependents_evidence: "graph".into(),
        provenance,
        confidence,
        stable_id: Some(new.id.clone()),
    }
}

fn added_change(symbol: &RevSymbol) -> EntityChange {
    EntityChange {
        kind: "added".into(),
        symbol_kind: symbol.kind.clone(),
        name: display_name(symbol),
        old_name: None,
        new_name: None,
        old_path: None,
        new_path: Some(symbol.path.clone()),
        old_signature: None,
        new_signature: Some(symbol.signature.clone()),
        before_start_line: None,
        after_start_line: Some(symbol.start),
        dependents_count: 0,
        dependents_evidence: "graph".into(),
        provenance: Provenance::Extracted,
        confidence: 1.0,
        stable_id: Some(symbol.id.clone()),
    }
}

fn removed_change(symbol: &RevSymbol) -> EntityChange {
    EntityChange {
        kind: "removed".into(),
        symbol_kind: symbol.kind.clone(),
        name: display_name(symbol),
        old_name: None,
        new_name: None,
        old_path: Some(symbol.path.clone()),
        new_path: None,
        old_signature: Some(symbol.signature.clone()),
        new_signature: None,
        before_start_line: Some(symbol.start),
        after_start_line: None,
        dependents_count: 0,
        dependents_evidence: "graph".into(),
        provenance: Provenance::Extracted,
        confidence: 1.0,
        stable_id: Some(symbol.id.clone()),
    }
}

type Dependents<'a> = HashMap<&'a str, (usize, bool)>;

fn dependents_index(graph: &RevisionGraph) -> Dependents<'_> {
    let mut index = Dependents::new();
    for edge in graph.relations.iter().filter(|edge| edge.kind == "CALLS") {
        let (count, ambiguous) = index.entry(&edge.to_id).or_default();
        *count += 1;
        *ambiguous |= edge.provenance == Provenance::Ambiguous;
    }
    index
}

fn attach_dependents(
    changes: &mut [EntityChange],
    after: &Dependents<'_>,
    before: &Dependents<'_>,
) {
    for change in changes {
        attach_one(change, after, before);
    }
}

fn attach_one(change: &mut EntityChange, after: &Dependents<'_>, before: &Dependents<'_>) {
    let index = if change.kind == "removed" {
        before
    } else {
        after
    };
    let id = change.stable_id.as_deref().unwrap_or("");
    let (count, ambiguous) = index.get(id).copied().unwrap_or_default();
    change.dependents_count = count;
    change.dependents_evidence = "graph".into();
    if ambiguous {
        change.provenance = Provenance::Inferred;
        change.confidence = change.confidence.min(0.8);
    }
}

fn breakdown(files: &[FileChange]) -> ProvenanceBreakdown {
    let mut out = ProvenanceBreakdown::default();
    for change in files.iter().flat_map(|f| &f.changes) {
        match change.provenance {
            Provenance::Extracted => out.extracted += 1,
            Provenance::Inferred => out.inferred += 1,
            Provenance::Ambiguous => out.ambiguous += 1,
        }
    }
    out
}

pub fn score_risk(files: &[FileChange]) -> RiskScore {
    let mut score = 0u32;
    let mut factors = Vec::new();
    let mut signature = 0usize;
    let mut dependents = 0usize;
    let mut publicish = 0usize;
    for change in files.iter().flat_map(|f| &f.changes) {
        dependents += change.dependents_count;
        match change.kind.as_str() {
            "signature_changed" | "removed" => {
                signature += 1;
                score += 3 + change.dependents_count as u32;
            }
            "renamed" | "moved" => score += 2 + change.dependents_count as u32,
            "body_changed" => score += 1 + (change.dependents_count as u32) / 2,
            "added" => score += 1,
            _ => {}
        }
        if change.dependents_count >= 3 {
            publicish += 1;
        }
    }
    if signature > 0 {
        factors.push(format!("{signature} signature or removal changes"));
    }
    if dependents > 0 {
        factors.push(format!("{dependents} graph-backed dependents"));
    }
    if publicish > 0 {
        factors.push(format!("{publicish} symbols with three or more dependents"));
    }
    if factors.is_empty() {
        factors.push("no exported dependents on the changed symbols".into());
    }
    let level = if score >= 8 || signature > 0 && dependents >= 3 {
        "high"
    } else if score >= 3 {
        "medium"
    } else {
        "low"
    };
    RiskScore {
        level: level.into(),
        score,
        factors,
    }
}

/// Fixture helper: parse two in-memory trees without Git.
pub fn diff_sources(before: &[(&str, &str)], after: &[(&str, &str)]) -> Result<ChangeSet> {
    Ok(compare(
        &graph_from_sources("base", before)?,
        &graph_from_sources("head", after)?,
        &[],
    ))
}

fn graph_from_sources(rev: &str, files: &[(&str, &str)]) -> Result<RevisionGraph> {
    RevisionGraph::from_sources(rev, files)
}
