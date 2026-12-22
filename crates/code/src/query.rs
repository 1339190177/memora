//! Working-tree definition, explanation, neighbor and snapshot queries.
use crate::{
    CodeIndex, RevRelation,
    git::GitRepo,
    identity::{self, STABLE_ID_VERSION},
    profile::IndexProfile,
    provenance::{self, Provenance},
    revision::{RevSymbol, RevisionDepth, RevisionGraph},
    revision_cache,
    revision_navigation::Navigation,
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufReader, BufWriter, Seek, Write},
    path::Path,
};

fn graph_direction(input: &str) -> Result<&'static str> {
    match input {
        "in" | "incoming" | "inbound" => Ok("in"),
        "out" | "outgoing" | "outbound" => Ok("out"),
        "both" => Ok("both"),
        _ => anyhow::bail!("expected direction in, out or both"),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthReport {
    pub status: String,
    pub source_files: usize,
    pub indexed_files: usize,
    pub symbols: usize,
    pub resolved_calls: usize,
    pub unresolved_calls: usize,
    pub skipped: usize,
    pub unindexed_files: usize,
    pub parse_failed_files: usize,
    pub stale_files: usize,
    pub flagged_files: usize,
    pub flagged_percentage: f64,
    pub threshold_percentage: f64,
    pub parse_cache_entries: i64,
    pub diagnostics: Vec<HealthDiagnostic>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    pub effect_scope: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Capabilities {
    pub semantic_languages: Vec<String>,
    pub inventory_only_languages: Vec<String>,
    pub relation_types: Vec<String>,
    pub relation_support_by_profile: BTreeMap<String, Vec<String>>,
    pub change_types: Vec<String>,
    pub features: Vec<String>,
    pub stable_id_version: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SymbolCard {
    pub id: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub is_test: bool,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Neighbor {
    /// Complete working-tree sites for a repeated call, including the primary site.
    #[serde(skip_serializing_if = "crate::single_site")]
    pub call_sites: Vec<crate::CallSite>,

    /// One-based hop from the query root on the reported traversal.
    pub depth: usize,
    /// Previous symbol on an indirect path. For inbound calls this is the callee.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_id: Option<String>,
    pub symbol: SymbolCard,
    pub direction: String,
    pub relation: String,
    pub line: usize,
    pub resolution: Option<String>,
    pub confidence: Option<f64>,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Serialize)]
pub struct DefResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExplainResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub callers: Vec<Neighbor>,
    pub callees: Vec<Neighbor>,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NeighborResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub neighbors: Vec<Neighbor>,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

fn rate(resolved: i64, total: i64) -> f64 {
    if total == 0 {
        1.0
    } else {
        resolved as f64 / total as f64
    }
}

impl CodeIndex<'_> {
    pub fn def(&self, name: &str, file: Option<&str>) -> Result<DefResult> {
        self.refresh()?;
        Ok(DefResult {
            query: name.into(),
            definitions: self.lookup(name, file)?,
            view: "working_tree".into(),
            revision: None,
        })
    }

    pub fn explain(&self, name: &str, file: Option<&str>) -> Result<ExplainResult> {
        self.refresh()?;
        let definitions = self.lookup(name, file)?;
        let mut callers = Vec::new();
        let mut callees = Vec::new();
        if definitions.len() == 1 {
            callers = self.neighbors_of(&definitions[0], "in", "CALLS", 1)?;
            callees = self.neighbors_of(&definitions[0], "out", "CALLS", 1)?;
        }
        Ok(ExplainResult {
            query: name.into(),
            definitions,
            callers,
            callees,
            view: "working_tree".into(),
            revision: None,
        })
    }

    pub fn graph_neighbors(
        &self,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        let direction = graph_direction(direction)?;
        self.refresh()?;
        let definitions = self.lookup(name, file)?;
        let mut neighbors = Vec::new();
        if definitions.len() == 1 {
            neighbors = self.neighbors_of(&definitions[0], direction, relation, depth.max(1))?;
        }
        Ok(NeighborResult {
            query: name.into(),
            definitions,
            neighbors,
            view: "working_tree".into(),
            revision: None,
        })
    }

    /// Look up a definition in a committed revision without refreshing or
    /// reading the working-tree index.
    pub fn def_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<DefResult> {
        self.navigate_revision(revision, name, |repo, commit, index| {
            let mut definitions = index.lookup(name, file)?;
            // Hydrate only a unique match after path filtering. Use the resolved
            // commit even if the ref moves. Never substitute a working-tree file.
            if let [card] = definitions.as_mut_slice()
                && card.start > 0
                && card.end >= card.start
                && let Some(source) = repo.blob(commit, &card.path)?
            {
                card.snippet = source
                    .lines()
                    .skip(card.start - 1)
                    .take((card.end - card.start + 1).min(40))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .chars()
                    .take(3000)
                    .collect();
            }
            Ok(DefResult {
                query: name.into(),
                definitions,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    /// Explain a symbol from a committed revision.
    pub fn explain_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<ExplainResult> {
        self.navigate_revision(revision, name, |_, commit, index| {
            let definitions = index.lookup(name, file)?;
            let (callers, callees) = if definitions.len() == 1 {
                (
                    revision_neighbors(index, &definitions[0].id, "in", "CALLS", 1)?,
                    revision_neighbors(index, &definitions[0].id, "out", "CALLS", 1)?,
                )
            } else {
                (Vec::new(), Vec::new())
            };
            Ok(ExplainResult {
                query: name.into(),
                definitions,
                callers,
                callees,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    /// List neighbors from a committed revision.
    pub fn graph_neighbors_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        let direction = graph_direction(direction)?;
        self.navigate_revision(revision, name, |_, commit, index| {
            let definitions = index.lookup(name, file)?;
            let neighbors = if definitions.len() == 1 {
                revision_neighbors(index, &definitions[0].id, direction, relation, depth.max(1))?
            } else {
                Vec::new()
            };
            Ok(NeighborResult {
                query: name.into(),
                definitions,
                neighbors,
                view: "committed_tree".into(),
                revision: Some(commit.into()),
            })
        })
    }

    fn navigate_revision<T>(
        &self,
        revision: &str,
        name: &str,
        query: impl Fn(&GitRepo, &str, &Navigation<'_>) -> Result<T>,
    ) -> Result<T> {
        ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
        let repo = GitRepo::open(self.project)?;
        revision_cache::navigate(
            self.db,
            &repo,
            revision,
            &self.revision_paths,
            |commit, index| query(&repo, commit, index),
        )
    }

    /// Load the resolved, project-scoped facts for a committed tree. Reuses
    /// the same persistent graph cache and file selection as a full committed
    /// snapshot, without serializing NDJSON or calculating history-only edges.
    pub fn load_revision(&self, revision: &str) -> Result<RevisionGraph> {
        self.load_revision_at_depth(revision, RevisionDepth::Resolved)
    }

    /// Internal graph endpoints for Studio. Omits external targets and
    /// unresolved evidence. Use load_revision for complete exports.
    pub fn load_studio_revision(&self, revision: &str) -> Result<RevisionGraph> {
        revision_cache::load_projected(
            self.db,
            &GitRepo::open(self.project)?,
            revision,
            &self.revision_paths,
            RevisionDepth::Resolved,
            Some(revision_cache::studio_edge),
            true,
        )
    }

    fn load_revision_at_depth(
        &self,
        revision: &str,
        depth: RevisionDepth,
    ) -> Result<RevisionGraph> {
        let repo = GitRepo::open(self.project)?;
        revision_cache::load(self.db, &repo, revision, &self.revision_paths, depth)
    }

    pub fn snapshot_ndjson(&self) -> Result<String> {
        self.snapshot_ndjson_profile(IndexProfile::Full)
    }

    pub fn snapshot_ndjson_profile(&self, profile: IndexProfile) -> Result<String> {
        Ok(snapshot_ndjson(self.worktree_snapshot_records(profile)?))
    }

    /// Write an Entire Graph compact v1 projection of the selected snapshot.
    pub fn write_compact_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        output: impl std::io::Write,
    ) -> Result<()> {
        crate::compact::write(&self.snapshot_records(revision, profile)?, output)
    }

    /// Write a SCIP index and return the machine-readable omission report.
    pub fn write_scip_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        output: impl std::io::Write,
    ) -> Result<serde_json::Value> {
        let records = self.snapshot_records(revision, profile)?;
        crate::scip::write(&records, output)
    }

    fn snapshot_records(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
    ) -> Result<Vec<serde_json::Value>> {
        match revision {
            Some(revision) => {
                let mut records = Vec::new();
                self.visit_revision_snapshot(revision, profile, |record| {
                    records.push(record);
                    Ok(())
                })?;
                Ok(records)
            }
            None => self.worktree_snapshot_records(profile),
        }
    }

    /// Write NDJSON in wire order while bounding the memory used by the body.
    pub fn write_ndjson_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        mut output: impl Write,
    ) -> Result<()> {
        if let Some(revision) = revision {
            return self.write_revision_ndjson(revision, profile, output);
        }
        if profile != IndexProfile::Full {
            for record in self.snapshot_records(revision, profile)? {
                write_snapshot_record(&mut output, &record)?;
            }
            return Ok(());
        }

        // The header reports counts from the end of the scan. Keep small
        // exports in memory, and spill larger bodies to a private temporary file.
        const BUFFER_BYTES: usize = 64 * 1024;
        let mut body =
            BufWriter::with_capacity(BUFFER_BYTES, tempfile::spooled_tempfile(4 * 1024 * 1024));
        let (header, summary) =
            self.full_worktree_snapshot(|record| write_snapshot_record(&mut body, &record))?;
        body.flush()?;
        let body = body.get_mut();
        body.rewind()?;
        write_snapshot_record(&mut output, &header)?;
        io::copy(
            &mut BufReader::with_capacity(BUFFER_BYTES, body),
            &mut output,
        )?;
        write_snapshot_record(&mut output, &summary)
    }

    fn worktree_snapshot_records(&self, profile: IndexProfile) -> Result<Vec<serde_json::Value>> {
        if profile == IndexProfile::Full {
            let mut records = vec![serde_json::Value::Null];
            let (header, summary) = self.full_worktree_snapshot(|record| {
                records.push(record);
                Ok(())
            })?;
            records[0] = header;
            records.push(summary);
            return Ok(records);
        }

        let tree = if self.revision_paths.has_explicit_rules() {
            crate::tree::TrackedTree::read_for_graph(self.project, &self.revision_paths)?
        } else {
            crate::tree::TrackedTree::read(self.project)?
        };
        Ok(apply_profile(
            self.working_light_records(&tree, profile)?,
            profile,
        ))
    }

    fn full_worktree_snapshot(
        &self,
        emit: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        if self.revision_paths.has_explicit_rules() {
            let tree =
                crate::tree::TrackedTree::read_for_graph(self.project, &self.revision_paths)?;
            // A scoped export must keep the working index's visibility intact.
            let db = rusqlite::Connection::open_in_memory()?;
            CodeIndex::new(&db, self.project).emit_worktree_snapshot(&tree, emit)
        } else {
            let tree = crate::tree::TrackedTree::read(self.project)?;
            self.emit_worktree_snapshot(&tree, emit)
        }
    }

    fn working_light_records(
        &self,
        tree: &crate::tree::TrackedTree,
        profile: IndexProfile,
    ) -> Result<Vec<serde_json::Value>> {
        let depth = RevisionDepth::for_profile(profile);
        let graph = RevisionGraph::working_light(tree, depth.extract_mode())?;
        let warnings: Vec<_> = graph
            .unreadable_sources
            .iter()
            .map(|path| {
                source_warning(path, "W_SOURCE_UNREADABLE", "source file could not be read")
            })
            .collect();
        let indexed_files = graph.parsed.len();
        let source_files = indexed_files + warnings.len();
        let partial_failures = warnings.len();
        let flagged_percentage = failure_percentage(partial_failures, source_files);
        let mut records = vec![serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "working_tree",
            "schema_features": ["partial_failures", "summary"],
            "warnings": warnings,
            "partial_failures": partial_failures,
        })];
        let summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": graph.files.len(),
            "symbols": graph.symbols.len(),
            "warnings": warnings,
            "partial_failures": partial_failures,
            "completeness": {
                "status": if (source_files > 0 && graph.symbols.is_empty()) || flagged_percentage >= 5.0 {
                    "degraded"
                } else {
                    "ok"
                },
                "source_files": source_files,
                "indexed_files": indexed_files,
                "flagged_files": partial_failures,
                "flagged_percentage": flagged_percentage,
                "threshold_percentage": 5.0,
            }
        });
        records.extend(
            graph
                .files
                .iter()
                .map(|(path, digest)| snapshot_file(path, digest)),
        );
        visit_graph_records(
            &graph,
            false,
            |v| {
                records.push(v);
                Ok(())
            },
            |_| true,
            false,
        )?;
        records.push(summary);
        Ok(records)
    }

    fn emit_worktree_snapshot(
        &self,
        tree: &crate::tree::TrackedTree,
        mut output: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        self.refresh_tree(tree, |_, _| Ok(()))?;
        let mut counts = serde_json::Map::new();
        let mut emit = |record: serde_json::Value| {
            if record["record_type"] == "relation" {
                count_relation(&mut counts, record["type"].as_str().expect("relation type"));
            }
            output(record)
        };
        let allowed = IndexProfile::Full.relation_set();
        let (calls_total, calls_resolved): (i64, i64) = self.db.query_row(
            "SELECT count(*), COALESCE(SUM(c.target IS NOT NULL),0) FROM code_call c
             JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let calls_unresolved = calls_total - calls_resolved;
        let resolution_rate = if calls_total == 0 {
            1.0
        } else {
            calls_resolved as f64 / calls_total as f64
        };
        let (internal_total, internal_resolved) = self.call_scope_counts(true)?;
        let (external_total, external_resolved) = self.call_scope_counts(false)?;
        let mut header = serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "working_tree",
            "schema_features": [
                "relation_provenance",
                "relation_resolution",
                "partial_failures",
                "summary"
            ],
            "relation_counts": null,
            "calls_total": calls_total,
            "calls_resolved": calls_resolved,
            "calls_unresolved": calls_unresolved,
            "resolution_rate": resolution_rate,
            "internal_calls_total": internal_total,
            "internal_calls_resolved": internal_resolved,
            "internal_resolution_rate": rate(internal_resolved, internal_total),
            "external_calls_total": external_total,
            "external_calls_resolved": external_resolved,
            "external_resolution_rate": rate(external_resolved, external_total),
        });
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=? ORDER BY path")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            emit(snapshot_file(&path, row.get_ref(1)?.as_str()?))?;
        }
        let mut imports = self.db.prepare(
            "SELECT f.path,i.module,i.target FROM code_import i
             JOIN code_file f ON f.id=i.file WHERE f.project=? AND i.target IS NULL
             ORDER BY f.path,i.module",
        )?;
        let mut seen_ext = std::collections::BTreeSet::new();
        let mut rows = imports.query([self.project])?;
        while let Some(row) = rows.next()? {
            let module: String = row.get(1)?;
            if seen_ext.insert(module.clone()) {
                emit(serde_json::json!({
                    "record_type": "external",
                    "id": format!("external:import:{module}"),
                    "kind": "import",
                    "value": module,
                }))?;
            }
        }
        let mut structural_symbols = Vec::new();
        let mut symbols = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,s.qualified",
        )?;
        let mut rows = symbols.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let id = {
                let stored: String = row.get(9)?;
                if stored.is_empty() {
                    identity::stable_id(&path, &kind, &qualified)
                } else {
                    stored
                }
            };
            let symbol = serde_json::json!({
                "record_type": "symbol",
                "id": id,
                "kind": kind,
                "name": row.get::<_, String>(1)?,
                "qualified": qualified,
                "path": path,
                "start": row.get::<_, i64>(4)?,
                "end": row.get::<_, i64>(5)?,
                "signature": row.get::<_, String>(8)?,
                "is_test": row.get::<_, i64>(7)? != 0,
                "language": identity::language(&path),
            });
            emit(symbol.clone())?;
            structural_symbols.push(symbol);
        }
        let mut calls = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,COALESCE(s.stable_id,''),tf.path,t.qualified,t.kind,
                    COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence,c.name,c.receiver
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=c.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? ORDER BY f.path,c.line",
        )?;
        let mut rows = calls.query([self.project])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let stored_from: String = row.get(3)?;
            let from_id = if stored_from.is_empty() {
                identity::stable_id(
                    &from_path,
                    &row.get::<_, String>(2)?,
                    &row.get::<_, String>(1)?,
                )
            } else {
                stored_from
            };
            let Some(to_path) = row.get::<_, Option<String>>(4)? else {
                emit(serde_json::json!({
                    "record_type": "unresolved_call",
                    "from_id": from_id,
                    "name": row.get::<_, String>(11)?,
                    "receiver": row.get::<_, String>(12)?,
                    "line": row.get::<_, i64>(8)?,
                }))?;
                continue;
            };
            let stored_to: String = row.get(7)?;
            let to_id = if stored_to.is_empty() {
                identity::stable_id(
                    &to_path,
                    &row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                )
            } else {
                stored_to
            };
            let resolution: Option<String> = row.get(9)?;
            let confidence: Option<f64> = row.get(10)?;
            emit(working_call_record(
                &from_id,
                &to_id,
                row.get(8)?,
                resolution.as_deref(),
                confidence,
            ))?;
        }
        let mut import_edges = self.db.prepare(
            "SELECT f.path,i.module,t.path,i.line FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target
             WHERE f.project=? ORDER BY f.path,i.line",
        )?;
        let mut rows = import_edges.query([self.project])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let module: String = row.get(1)?;
            let to_id = match row.get::<_, Option<String>>(2)? {
                Some(path) => format!("file:{path}"),
                None => format!("external:import:{module}"),
            };
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{from_path}"),
                "to_id": to_id,
                "type": "IMPORTS",
                "line": row.get::<_, i64>(3)?,
                "resolution": "import",
                "confidence": 1.0,
                "provenance": Provenance::Extracted,
            }))?;
        }
        let mut rels = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,tf.path,t.qualified,t.kind,c.line,c.kind,c.resolution,c.confidence,c.name,
                    s.stable_id,t.stable_id
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=c.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=?1 AND (c.target IS NOT NULL OR c.inference IS NOT ?2)
             ORDER BY f.path,c.line,c.kind",
        )?;
        let mut seen_external = std::collections::BTreeSet::new();
        let mut rows = rels.query([self.project, crate::graph::CONSTRUCTOR_CANDIDATE])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let from_id = match row
                .get::<_, Option<String>>(11)?
                .filter(|id| !id.is_empty())
            {
                Some(id) => id,
                None => identity::stable_id(
                    &from_path,
                    &row.get::<_, String>(2)?,
                    &row.get::<_, String>(1)?,
                ),
            };
            let kind = row.get_ref(7)?.as_str()?;
            if !allowed.contains(&kind) {
                continue;
            }
            let name: String = row.get(10)?;
            let to_path: Option<String> = row.get(3)?;
            let external = to_path
                .is_none()
                .then(|| crate::relations::external_descriptor(kind, &name))
                .flatten();
            let to_id = if let Some((id, _, _)) = &external {
                id.clone()
            } else {
                match to_path.as_deref() {
                    Some(path) => match row
                        .get::<_, Option<String>>(12)?
                        .filter(|id| !id.is_empty())
                    {
                        Some(id) => id,
                        None => identity::stable_id(
                            path,
                            &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                            &row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        ),
                    },
                    None => format!("unresolved:{name}"),
                }
            };
            if let Some((id, external_kind, value)) = external
                && seen_external.insert(id.clone())
            {
                emit(serde_json::json!({
                    "record_type": "external",
                    "id": id,
                    "kind": external_kind,
                    "value": value,
                }))?;
            }
            let resolution: Option<String> = row.get(8)?;
            let confidence: Option<f64> = row.get(9)?;
            let mut record = serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": kind,
                "line": row.get::<_, i64>(6)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            });
            attach_flow_evidence(&mut record, Some(&from_path), to_path.as_deref());
            emit(record)?;
        }
        let mut routes = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,COALESCE(s.stable_id,''),e.route
             FROM code_endpoint e
             JOIN code_symbol s ON s.id=e.wrapper
             JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,e.route",
        )?;
        let mut rows = routes.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let qualified: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let stored: String = row.get(4)?;
            let from_id = if stored.is_empty() {
                identity::stable_id(&path, &kind, &qualified)
            } else {
                stored
            };
            let route: String = row.get(5)?;
            let to_id = format!("external:route:{route}");
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "HANDLES_ROUTE",
                "line": row.get::<_, i64>(3)?,
                "resolution": "pattern",
                "confidence": 0.7,
                "provenance": provenance::http_route(),
            }))?;
            emit(serde_json::json!({
                "record_type": "external",
                "id": to_id,
                "kind": "route",
                "value": route,
            }))?;
        }
        self.append_cochange_edges(&mut emit, "HEAD")?;
        for edge in record_structure(&structural_symbols) {
            emit(edge.record(false))?;
        }
        drop(structural_symbols);
        let health = self.health_for_tree(tree)?;
        let warning_values = health
            .diagnostics
            .iter()
            .map(|diagnostic| {
                serde_json::json!({
                    "code": diagnostic.code,
                    "path": diagnostic.path,
                    "message": diagnostic.message,
                    "effect_scope": diagnostic.effect_scope,
                })
            })
            .collect::<Vec<_>>();
        header["warnings"] = serde_json::Value::Array(warning_values.clone());
        header["partial_failures"] = serde_json::json!(health.parse_failed_files);
        let files = self.db.query_row(
            "SELECT count(*) FROM code_file WHERE project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )?;
        let symbols = self.db.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )?;
        let mut summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": files,
            "symbols": symbols,
            "relations": null,
            "warnings": warning_values,
            "partial_failures": health.parse_failed_files,
            "completeness": {
                "status": health.status,
                "source_files": health.source_files,
                "indexed_files": health.indexed_files,
                "flagged_files": health.flagged_files,
                "flagged_percentage": health.flagged_percentage,
                "threshold_percentage": health.threshold_percentage,
            },
        });
        profile_metadata(&mut header, IndexProfile::Full, &counts);
        profile_metadata(&mut summary, IndexProfile::Full, &counts);
        Ok((header, summary))
    }

    pub fn snapshot_revision_ndjson(&self, revision: &str) -> Result<String> {
        self.snapshot_revision_ndjson_profile(revision, IndexProfile::Full)
    }

    pub fn snapshot_revision_ndjson_profile(
        &self,
        revision: &str,
        profile: IndexProfile,
    ) -> Result<String> {
        let mut bytes = Vec::new();
        self.write_revision_ndjson(revision, profile, &mut bytes)?;
        Ok(String::from_utf8(bytes)?)
    }

    /// Stream a committed snapshot without retaining the serialized graph.
    pub fn write_revision_ndjson(
        &self,
        revision: &str,
        profile: IndexProfile,
        mut writer: impl std::io::Write,
    ) -> Result<()> {
        self.visit_revision_snapshot(revision, profile, |record| {
            serde_json::to_writer(&mut writer, &record)?;
            writer.write_all(b"\n")?;
            Ok(())
        })
    }

    fn visit_revision_snapshot(
        &self,
        revision: &str,
        profile: IndexProfile,
        mut emit: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<()> {
        let depth = RevisionDepth::for_profile(profile);
        let graph = self.load_revision_at_depth(revision, depth)?;
        let warnings = graph
            .unreadable_sources
            .iter()
            .map(|path| {
                source_warning(
                    path,
                    "W_SOURCE_UNREADABLE",
                    "committed source blob was skipped",
                )
            })
            .collect::<Vec<_>>();
        let partial_failures = warnings.len();
        let source_files = graph.files.len() + partial_failures;
        let flagged_percentage = failure_percentage(partial_failures, source_files);
        // The header precedes all edges. Count in emission order and retain
        // borrowed target ids so we can filter externals before writing them.
        let allowed = profile.relation_set();
        let mut counts = serde_json::Map::new();
        let mut history = Vec::new();
        if profile == IndexProfile::Full {
            let paths = graph.files.keys().cloned().collect();
            self.append_cochange_edges_with_paths(
                &mut |record| {
                    count_relation(&mut counts, "FILE_CHANGES_WITH");
                    history.push(record);
                    Ok(())
                },
                &graph.rev,
                &paths,
            )?;
        }
        let mut referenced = std::collections::HashSet::new();
        for relation in &graph.relations {
            if allowed.contains(&relation.kind.as_str()) {
                count_relation(&mut counts, &relation.kind);
                if relation.to_id.starts_with("external:") {
                    referenced.insert(relation.to_id.as_str());
                }
            }
        }
        let structural = structure(graph.symbols.iter().map(|s| Declaration {
            path: &s.path,
            qualified: &s.qualified,
            name: &s.name,
            id: &s.id,
            start: s.start as u64,
            end: s.end as u64,
        }));
        for edge in &structural {
            if allowed.contains(&edge.kind) {
                count_relation(&mut counts, edge.kind);
            }
        }
        let mut header = serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "committed_tree",
            "revision": graph.rev,
            "tree": graph.tree,
            "path_selection": graph.path_selection,
            "schema_features": [
                "relation_provenance",
                "relation_resolution",
                "committed_path_selection",
                "summary"
            ],
            "relation_counts": null,
            "warnings": warnings,
            "partial_failures": partial_failures,
        });
        profile_metadata(&mut header, profile, &counts);
        emit(header)?;
        for (path, digest) in &graph.files {
            emit(snapshot_file(path, digest))?;
        }
        for edge in history {
            emit(edge)?;
        }
        visit_graph_records(
            &graph,
            true,
            |record| {
                if record["record_type"] == "external"
                    && !referenced.contains(record["id"].as_str().unwrap_or_default())
                {
                    return Ok(());
                }
                emit(record)
            },
            |kind| allowed.contains(&kind),
            profile == IndexProfile::Fast,
        )?;
        for edge in structural {
            if allowed.contains(&edge.kind) {
                emit(edge.record(profile == IndexProfile::Fast))?;
            }
        }
        let mut summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": graph.files.len(),
            "symbols": graph.symbols.len(),
            "relations": null,
            "warnings": warnings,
            "partial_failures": partial_failures,
            "completeness": {
                "status": if flagged_percentage >= 5.0 { "degraded" } else { "ok" },
                "source_files": source_files,
                "indexed_files": graph.files.len(),
                "flagged_files": partial_failures,
                "flagged_percentage": flagged_percentage,
                "threshold_percentage": 5.0,
            },
        });
        profile_metadata(&mut summary, profile, &counts);
        emit(summary)
    }

    pub fn symbols_ndjson(&self, file: Option<&str>) -> Result<String> {
        self.symbols_ndjson_profile(file, IndexProfile::Full)
    }

    pub fn symbols_ndjson_profile(
        &self,
        file: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        if profile != IndexProfile::Full || self.revision_paths.has_explicit_rules() {
            return Ok(filter_snapshot_records(
                self.worktree_snapshot_records(profile)?,
                |record| {
                    record.get("record_type").and_then(|value| value.as_str()) == Some("symbol")
                        && file.is_none_or(|path| {
                            record.get("path").and_then(|value| value.as_str()) == Some(path)
                        })
                },
            ));
        }
        self.symbols_ndjson_full(file)
    }

    fn symbols_ndjson_full(&self, file: Option<&str>) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        let mut sql = String::from(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?1",
        );
        let mut values = vec![self.project];
        if let Some(file) = file {
            sql.push_str(" AND f.path=?2");
            values.push(file);
        }
        sql.push_str(" ORDER BY f.path,s.first_line,s.qualified");
        let mut symbols = self.db.prepare(&sql)?;
        let mut rows = symbols.query(rusqlite::params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(8)?;
            let id = if stored.is_empty() {
                identity::stable_id(&path, &kind, &qualified)
            } else {
                stored
            };
            lines.push(
                serde_json::json!({
                    "record_type": "symbol",
                    "id": id,
                    "kind": kind,
                    "name": row.get::<_, String>(1)?,
                    "qualified": qualified,
                    "path": path,
                    "start": row.get::<_, i64>(4)?,
                    "end": row.get::<_, i64>(5)?,
                    "signature": row.get::<_, String>(7)?,
                    "is_test": row.get::<_, i64>(6)? != 0,
                    "language": identity::language(&path),
                })
                .to_string(),
            );
        }
        if lines.is_empty() {
            return Ok(String::new());
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn symbols_revision_ndjson(&self, revision: &str, file: Option<&str>) -> Result<String> {
        self.symbols_revision_ndjson_profile(revision, file, IndexProfile::Full)
    }

    pub fn symbols_revision_ndjson_profile(
        &self,
        revision: &str,
        file: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        let depth = RevisionDepth::for_profile(profile);
        let symbols = if let Some(file) = file {
            let repo = GitRepo::open(self.project)?;
            let commit = repo.resolve(revision)?;
            let mut paths = self.revision_paths.select(&repo, &commit)?.source;
            paths.retain(|path| path == file);
            RevisionGraph::symbols_selected(&repo, &commit, self.db, &paths, depth)?
        } else {
            self.load_revision_at_depth(revision, depth)?.symbols
        };
        Ok(snapshot_ndjson(
            symbols
                .iter()
                .map(|symbol| revision_symbol_record(symbol, true)),
        ))
    }

    pub fn edges_ndjson(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.edges_ndjson_profile(from, to, relation, IndexProfile::Full)
    }

    pub fn edges_ndjson_profile(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        if profile == IndexProfile::Full
            && !self.revision_paths.has_explicit_rules()
            && relation == Some("CALLS")
            && (from.is_some() || to.is_some())
        {
            return self.working_call_edges(from, to);
        }
        Ok(filter_snapshot_records(
            self.worktree_snapshot_records(profile)?,
            |record| match_edge_record(record, from, to, relation),
        ))
    }

    fn working_call_edges(&self, from: Option<&str>, to: Option<&str>) -> Result<String> {
        self.refresh()?;
        let (endpoint, column) = match (from, to) {
            (Some(id), _) => (id, "caller"),
            (None, Some(id)) => (id, "target"),
            (None, None) => unreachable!("filtered call export requires an endpoint"),
        };
        // The stable ID index also finds empty IDs in migrated indexes. Rebuild
        // those IDs with the same formula as the snapshot.
        let sql = format!(
            "WITH focus(id) AS (
                SELECT s.id FROM code_symbol s INDEXED BY code_by_stable_id
                JOIN code_file f ON f.id=s.file
                WHERE s.stable_id=?2 AND f.project=?1
                UNION
                SELECT s.id FROM code_symbol s INDEXED BY code_by_stable_id
                JOIN code_file f ON f.id=s.file
                WHERE s.stable_id='' AND f.project=?1
                  AND ?3 || ':' || f.path || ':' || s.kind || ':' || s.qualified = ?2
             )
             SELECT COALESCE(NULLIF(s.stable_id,''),?3 || ':' || f.path || ':' || s.kind || ':' || s.qualified),
                    COALESCE(NULLIF(t.stable_id,''),?3 || ':' || tf.path || ':' || t.kind || ':' || t.qualified),
                    c.line,c.resolution,c.confidence
             FROM focus CROSS JOIN code_call c ON c.{column}=focus.id
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file AND f.project=?1
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             ORDER BY f.path,c.line,s.id,c.name,c.receiver,c.col",
        );
        let mut statement = self.db.prepare(&sql)?;
        let mut rows = statement.query(params![self.project, endpoint, STABLE_ID_VERSION])?;
        let mut output = String::new();
        while let Some(row) = rows.next()? {
            let source = row.get_ref(0)?.as_str()?;
            let target = row.get_ref(1)?.as_str()?;
            if from.is_some_and(|id| id != source) || to.is_some_and(|id| id != target) {
                continue;
            }
            let record = working_call_record(
                source,
                target,
                row.get(2)?,
                row.get_ref(3)?.as_str_or_null()?,
                row.get(4)?,
            );
            append_ndjson_line(&mut output, &record);
        }
        Ok(output)
    }

    pub fn edges_revision_ndjson(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.edges_revision_ndjson_profile(revision, from, to, relation, IndexProfile::Full)
    }

    pub fn edges_revision_ndjson_profile(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        if profile == IndexProfile::Full
            && let Some(kind) = relation
            && kind != "FILE_CHANGES_WITH"
            && crate::relations::RELATION_TYPES.contains(&kind)
            && let Some(endpoint) = from.or(to)
        {
            let repo = GitRepo::open(self.project)?;
            return revision_cache::navigate(
                self.db,
                &repo,
                revision,
                &self.revision_paths,
                |_, index| {
                    let mut result = String::new();
                    for edge in index.edges(endpoint, from.is_some(), kind)? {
                        if from.is_some_and(|want| want != edge.from_id)
                            || to.is_some_and(|want| want != edge.to_id)
                        {
                            continue;
                        }
                        let (source, target) = match (kind, edge.resolution.as_str()) {
                            ("DATA_FLOWS", "argument_flow") => (index.symbol(&edge.from_id)?, None),
                            ("DATA_FLOWS", "return_flow") => (None, index.symbol(&edge.to_id)?),
                            _ => (None, None),
                        };
                        let record = revision_relation_record(
                            &edge,
                            source.as_ref().map(|symbol| symbol.path.as_str()),
                            target.as_ref().map(|symbol| symbol.path.as_str()),
                        );
                        append_ndjson_line(&mut result, &record);
                    }
                    Ok(result)
                },
            );
        }
        Ok(filter_snapshot_records(
            self.snapshot_records(Some(revision), profile)?,
            |record| match_edge_record(record, from, to, relation),
        ))
    }

    pub fn health(&self) -> Result<HealthReport> {
        let tree = crate::tree::TrackedTree::read(self.project)?;
        self.health_for_tree(&tree)
    }

    fn health_for_tree(&self, tree: &crate::tree::TrackedTree) -> Result<HealthReport> {
        crate::revcache::ensure(self.db)?;
        let mut indexed = BTreeMap::new();
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=?")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            indexed.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
        }
        let symbols = self.db.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let resolved_calls = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NOT NULL",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let unresolved_calls = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NULL",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let root = Path::new(self.project);
        let mut source_files = 0usize;
        let mut unindexed_files = 0usize;
        let mut parse_failed_files = 0usize;
        let mut stale_files = 0usize;
        let mut diagnostics = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (path, _) in &tree.files {
            if !crate::parse::supports(Path::new(path)) {
                continue;
            }
            source_files += 1;
            seen.insert(path.clone());
            let Some(src) = crate::read(root, path)? else {
                parse_failed_files += 1;
                diagnostics.push(HealthDiagnostic {
                    code: "W_SOURCE_UNREADABLE".into(),
                    path: path.clone(),
                    message: "source file could not be read".into(),
                    effect_scope: "file".into(),
                });
                continue;
            };
            match indexed.get(path) {
                None => {
                    if crate::parse::extract_path(Path::new(path), &src).is_err() {
                        parse_failed_files += 1;
                        diagnostics.push(HealthDiagnostic {
                            code: "W_PARSE_FAILED".into(),
                            path: path.clone(),
                            message: "source parsing failed".into(),
                            effect_scope: "file".into(),
                        });
                    } else {
                        unindexed_files += 1;
                        diagnostics.push(HealthDiagnostic {
                            code: "W_INDEX_MISSING".into(),
                            path: path.clone(),
                            message: "source file is eligible but not indexed".into(),
                            effect_scope: "file".into(),
                        });
                    }
                }
                Some(digest) if digest != &crate::digest(&src) => {
                    stale_files += 1;
                    diagnostics.push(HealthDiagnostic {
                        code: "W_INDEX_STALE".into(),
                        path: path.clone(),
                        message: "indexed digest differs from the working-tree source".into(),
                        effect_scope: "file".into(),
                    });
                }
                Some(_) => {}
            }
        }
        for path in indexed.keys() {
            if !seen.contains(path) && crate::parse::supports(Path::new(path)) {
                stale_files += 1;
                diagnostics.push(HealthDiagnostic {
                    code: "W_INDEX_ORPHANED".into(),
                    path: path.clone(),
                    message: "indexed source file is absent from the working tree".into(),
                    effect_scope: "file".into(),
                });
            }
        }
        let indexed_files = indexed
            .keys()
            .filter(|path| crate::parse::supports(Path::new(path)))
            .count();
        let flagged_files = unindexed_files + parse_failed_files + stale_files;
        let flagged_percentage = failure_percentage(flagged_files, source_files);
        let status = if (source_files > 0 && symbols == 0) || flagged_percentage >= 5.0 {
            "degraded"
        } else {
            "ok"
        };
        Ok(HealthReport {
            status: status.into(),
            source_files,
            indexed_files,
            symbols,
            resolved_calls,
            unresolved_calls,
            skipped: tree.skipped,
            unindexed_files,
            parse_failed_files,
            stale_files,
            flagged_files,
            flagged_percentage,
            threshold_percentage: 5.0,
            parse_cache_entries: crate::revcache::entries(self.db)?,
            diagnostics,
        })
    }

    fn append_cochange_edges(
        &self,
        emit: &mut impl FnMut(serde_json::Value) -> Result<()>,
        revision: &str,
    ) -> Result<()> {
        let mut stmt = self
            .db
            .prepare("SELECT path FROM code_file WHERE project=? ORDER BY path")?;
        let paths = stmt
            .query_map([self.project], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        self.append_cochange_edges_with_paths(emit, revision, &paths)
    }

    fn append_cochange_edges_with_paths(
        &self,
        emit: &mut impl FnMut(serde_json::Value) -> Result<()>,
        revision: &str,
        paths: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let repo = GitRepo::open(self.project)?;
        if repo.resolve(revision).is_err() {
            return Ok(());
        }
        for (left, right, count) in repo.cochange_pairs(revision, paths, 128)? {
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{left}"),
                "to_id": format!("file:{right}"),
                "type": "FILE_CHANGES_WITH",
                "line": 0,
                "resolution": "history",
                "confidence": (count as f64 / 4.0).min(1.0),
                "count": count,
                "provenance": provenance::cochange(),
            }))?;
        }
        Ok(())
    }

    pub fn capabilities() -> Capabilities {
        let relation_support_by_profile = [
            IndexProfile::Full,
            IndexProfile::Fast,
            IndexProfile::SyntaxOnly,
        ]
        .into_iter()
        .map(|profile| {
            (
                profile.as_str().into(),
                profile
                    .relation_set()
                    .into_iter()
                    .map(String::from)
                    .collect(),
            )
        })
        .collect();
        Capabilities {
            semantic_languages: vec![
                "rust".into(),
                "python".into(),
                "javascript".into(),
                "typescript".into(),
                "go".into(),
                "java".into(),
                "csharp".into(),
                "php".into(),
                "bash".into(),
                "zsh".into(),
                "ruby".into(),
                "lua".into(),
                "swift".into(),
                "scala".into(),
                "dart".into(),
                "zig".into(),
                "clojure".into(),
                "clojurescript".into(),
                "r".into(),
                "objc".into(),
                "cue".into(),
                "elixir".into(),
                "erlang".into(),
                "haskell".into(),
                "ocaml".into(),
                "perl".into(),
                "julia".into(),
                "fsharp".into(),
                "groovy".into(),
                "kotlin".into(),
                "c".into(),
                "cpp".into(),
                "sql".into(),
                "cobol".into(),
                "graphql".into(),
                "protobuf".into(),
                "terraform".into(),
                "hcl".into(),
                "yaml".into(),
            ],
            inventory_only_languages: vec![
                "dockerfile".into(),
                "docker-compose".into(),
                "kustomize".into(),
                "helm".into(),
            ],
            relation_types: IndexProfile::Full
                .relation_set()
                .into_iter()
                .map(String::from)
                .collect(),
            relation_support_by_profile,
            change_types: vec![
                "added".into(),
                "removed".into(),
                "renamed".into(),
                "moved".into(),
                "signature_changed".into(),
                "body_changed".into(),
            ],
            features: vec![
                "semantic_diff".into(),
                "architecture_analysis".into(),
                "architecture_wiki".into(),
                "committed_relation_path".into(),
                "committed_outline".into(),
                "caller_coverage".into(),
                "pr_overlap".into(),
                "revision_parse_cache".into(),
                "impact".into(),
                "snapshot".into(),
                "compact_snapshot_ndjson_v1".into(),
                "compact_snapshot_query".into(),
                "scip_snapshot_experimental".into(),
                "symbols".into(),
                "edges".into(),
                "committed_tree_queries".into(),
                "committed_tree_graph_cache".into(),
                "committed_tree_path_rules".into(),
                "committed_tree_syntax_only".into(),
                "working_tree_syntax_only".into(),
                "shallow_graph_exports".into(),
                "working_tree_export_path_rules".into(),
                "snapshot_structural_relations".into(),
                "near_clone_similarity".into(),
                "direct_return_value_flow".into(),
                "local_return_value_flow".into(),
                "awaited_return_value_flow".into(),
                "while_loop_transfer_flow".into(),
                "parameter_argument_flow".into(),
                "static_container_projection_flow".into(),
                "health".into(),
                "iac_resources".into(),
                "resource_dependencies".into(),
            ],
            stable_id_version: STABLE_ID_VERSION.into(),
        }
    }

    fn call_scope_counts(&self, internal: bool) -> Result<(i64, i64)> {
        let mut types = std::collections::BTreeSet::new();
        let mut functions = std::collections::BTreeSet::new();
        let mut stmt = self.db.prepare(
            "SELECT s.name, s.qualified, s.kind FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=?",
        )?;
        let mut rows = stmt.query([self.project])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let qualified: String = row.get(1)?;
            let kind: String = row.get(2)?;
            if matches!(kind.as_str(), "type" | "interface" | "enum" | "alias") {
                types.insert(name.clone());
            }
            if kind == "function" {
                if let Some((owner, _)) = qualified.rsplit_once("::") {
                    types.insert(owner.split('<').next().unwrap_or(owner).to_string());
                } else {
                    functions.insert(name);
                }
            }
        }
        let mut total = 0;
        let mut resolved = 0;
        let mut calls = self.db.prepare(
            "SELECT c.name, c.receiver, COALESCE(c.inferred_type,''), c.target
             FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=?",
        )?;
        let mut rows = calls.query([self.project])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let receiver: String = row.get(1)?;
            let inferred: String = row.get(2)?;
            let target: Option<i64> = row.get(3)?;
            let tip = if inferred.is_empty() {
                receiver.as_str()
            } else {
                inferred.as_str()
            };
            let tip = tip
                .split('<')
                .next()
                .unwrap_or(tip)
                .rsplit("::")
                .next()
                .unwrap_or(tip);
            let is_internal = types.contains(tip)
                || matches!(tip, "self" | "Self" | "this")
                || (receiver.is_empty() && functions.contains(&name));
            if is_internal == internal {
                total += 1;
                if target.is_some() {
                    resolved += 1;
                }
            }
        }
        Ok((total, resolved))
    }

    pub(crate) fn lookup(&self, name: &str, file: Option<&str>) -> Result<Vec<SymbolCard>> {
        ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND (s.name=? OR s.qualified=?)
             ORDER BY f.path,s.first_line",
        )?;
        let mut rows = stmt.query(params![self.project, name, name])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if file.is_some_and(|want| want != path) {
                continue;
            }
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(9)?;
            found.push(SymbolCard {
                id: if stored.is_empty() {
                    identity::stable_id(&path, &kind, &qualified)
                } else {
                    stored
                },
                path,
                name: row.get(1)?,
                qualified,
                kind,
                start: row.get::<_, i64>(4)? as usize,
                end: row.get::<_, i64>(5)? as usize,
                snippet: row.get(6)?,
                is_test: row.get::<_, i64>(7)? != 0,
                signature: row.get(8)?,
            });
        }
        Ok(found)
    }

    pub(crate) fn neighbors_of(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        let relation = crate::relations::normalize(relation);
        if !crate::relations::known(&relation) {
            return Ok(Vec::new());
        }
        if direction == "both" {
            let mut inbound = self.neighbors_of(symbol, "in", &relation, depth)?;
            let mut outbound = self.neighbors_of(symbol, "out", &relation, depth)?;
            inbound.append(&mut outbound);
            return Ok(inbound);
        }
        let kinds: Vec<&str> = if relation == "ALL" {
            vec![
                "CALLS",
                "IMPORTS",
                "USES_TYPE",
                "PARAM_TYPE",
                "RETURNS_TYPE",
                "IMPLEMENTS",
                "EXTENDS",
                "INHERITS",
                "OVERRIDES",
                "READS_FIELD",
                "WRITES_FIELD",
                "ACCESSES",
                "CONSTRUCTS",
                "ASYNC_CALLS",
                "DATA_FLOWS",
                "HTTP_CALLS",
                "EMITS",
                "LISTENS_ON",
                "HANDLES_TOOL",
                "HANDLES_GRPC",
                "HANDLES_GRAPHQL",
                "HANDLES_TRPC",
                "CONFIGURES",
                "RESOURCE_DEPENDS_ON",
                "SIMILAR_TO",
                "TESTS",
            ]
        } else {
            vec![relation.as_str()]
        };
        let mut out = Vec::new();
        for kind in kinds {
            out.extend(self.neighbors_kind(symbol, direction, kind, depth)?);
        }
        Ok(out)
    }

    fn neighbors_kind(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        if relation == "IMPORTS" {
            return self.import_neighbors(symbol, direction);
        }
        let mut out: Vec<Neighbor> = Vec::new();
        let mut frontier = vec![(
            symbol.path.clone(),
            symbol.qualified.clone(),
            symbol.id.clone(),
        )];
        let mut seen = std::collections::BTreeSet::new();
        // Stable IDs distinguish overloads sharing the same file and display name.
        let key = |path: &str, name: &str, id: &str| {
            (
                path.to_owned(),
                name.to_owned(),
                (relation == "CALLS").then(|| id.to_owned()),
            )
        };
        seen.insert(key(&symbol.path, &symbol.qualified, &symbol.id));
        for hop in 1..=depth.min(4) {
            let mut next = Vec::new();
            for (current_path, current, current_id) in &frontier {
                // Only coalesce sites belonging to this parent. Other paths to an
                // already visited node must not inherit its first predecessor.
                let mut positions = BTreeMap::<_, usize>::new();
                let sql = neighbor_sql(relation, direction);
                let mut stmt = self.db.prepare(sql)?;
                let mut rows = if relation == "CALLS" {
                    stmt.query(params![self.project, current_path, current, current_id])?
                } else {
                    stmt.query(params![self.project, current_path, current, relation])?
                };
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let qualified: String = row.get(2)?;
                    let kind: String = row.get(3)?;
                    let stored: String = row.get(9)?;
                    let id = if stored.is_empty() {
                        identity::stable_id(&path, &kind, &qualified)
                    } else {
                        stored
                    };
                    let key = key(&path, &qualified, &id);
                    let site = || -> Result<crate::CallSite> {
                        Ok(crate::CallSite {
                            line: row.get::<_, i64>(10)? as usize,
                            col: row.get::<_, i64>(13)? as usize,
                            resolution: row.get(11)?,
                            confidence: row.get(12)?,
                        })
                    };
                    if !seen.insert(key.clone()) {
                        if let Some(&i) = positions.get(&key) {
                            out[i].call_sites.push(site()?);
                        }
                        continue;
                    }
                    let mut call_sites = Vec::new();
                    if relation == "CALLS" {
                        positions.insert(key, out.len());
                        call_sites.push(site()?);
                    }
                    let resolution: Option<String> = row.get(11)?;
                    let confidence: Option<f64> = row.get(12)?;
                    let card = SymbolCard {
                        id,
                        path: path.clone(),
                        name: row.get(1)?,
                        qualified: qualified.clone(),
                        kind,
                        start: row.get::<_, i64>(4)? as usize,
                        end: row.get::<_, i64>(5)? as usize,
                        snippet: row.get(6)?,
                        is_test: row.get::<_, i64>(7)? != 0,
                        signature: row.get(8)?,
                    };
                    next.push((path, qualified, card.id.clone()));
                    out.push(Neighbor {
                        call_sites,
                        depth: hop,
                        via_id: (hop > 1).then(|| current_id.clone()),
                        symbol: card,
                        direction: direction.into(),
                        relation: relation.into(),
                        line: row.get::<_, i64>(10)? as usize,
                        provenance: provenance::from_resolution(resolution.as_deref(), confidence),
                        resolution,
                        confidence,
                    });
                }
            }
            frontier = next;
        }
        Ok(out)
    }

    fn import_neighbors(&self, symbol: &SymbolCard, direction: &str) -> Result<Vec<Neighbor>> {
        let sql = if direction == "out" {
            "SELECT COALESCE(t.path, i.module), i.local, i.module, i.line
             FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target
             WHERE f.project=? AND f.path=?"
        } else {
            "SELECT f.path, i.local, i.module, i.line
             FROM code_import i
             JOIN code_file f ON f.id=i.file
             JOIN code_file t ON t.id=i.target
             WHERE t.project=? AND t.path=?"
        };
        let mut stmt = self.db.prepare(sql)?;
        let mut rows = stmt.query(params![self.project, symbol.path])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            out.push(Neighbor {
                call_sites: Vec::new(),
                depth: 1,
                via_id: None,
                symbol: SymbolCard {
                    id: format!("file:{path}"),
                    path: path.clone(),
                    name: row.get(1)?,
                    qualified: path,
                    kind: "file".into(),
                    start: 1,
                    end: 1,
                    signature: String::new(),
                    is_test: false,
                    snippet: String::new(),
                },
                direction: direction.into(),
                relation: "IMPORTS".into(),
                line: row.get::<_, i64>(3)? as usize,
                resolution: Some("import".into()),
                confidence: Some(1.0),
                provenance: Provenance::Extracted,
            });
        }
        Ok(out)
    }
}

pub(crate) fn revision_card(symbol: &RevSymbol) -> SymbolCard {
    SymbolCard {
        id: symbol.id.clone(),
        path: symbol.path.clone(),
        name: symbol.name.clone(),
        qualified: symbol.qualified.clone(),
        kind: symbol.kind.clone(),
        start: symbol.start,
        end: symbol.end,
        signature: symbol.signature.clone(),
        is_test: symbol.is_test,
        // RevisionGraph deliberately keeps parse products compact. A caller
        // can request the source through snapshot/symbol records when it needs
        // the full body, while definition cards still preserve stable identity
        // and declaration coordinates.
        snippet: String::new(),
    }
}

fn revision_endpoint(index: &Navigation<'_>, id: &str) -> Result<Option<SymbolCard>> {
    if let Some(symbol) = index.symbol(id)? {
        return Ok(Some(symbol));
    }
    if let Some(path) = id.strip_prefix("file:") {
        return Ok(Some(SymbolCard {
            id: id.to_owned(),
            path: path.to_owned(),
            name: path.to_owned(),
            qualified: path.to_owned(),
            kind: "file".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        }));
    }
    if id.starts_with("external:") {
        let value = id.trim_start_matches("external:");
        return Ok(Some(SymbolCard {
            id: id.to_owned(),
            path: String::new(),
            name: value.to_owned(),
            qualified: id.to_owned(),
            kind: "external".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        }));
    }
    Ok(None)
}

pub(crate) fn revision_lookup(
    graph: &RevisionGraph,
    name: &str,
    file: Option<&str>,
) -> Result<Vec<SymbolCard>> {
    ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
    let mut found = graph
        .symbols
        .iter()
        .filter(|symbol| {
            (symbol.name == name || symbol.qualified == name)
                && file.is_none_or(|path| path == symbol.path)
        })
        .map(revision_card)
        .collect::<Vec<_>>();
    found.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.start.cmp(&right.start))
            .then(left.qualified.cmp(&right.qualified))
    });
    Ok(found)
}

pub(crate) fn revision_neighbors(
    index: &Navigation<'_>,
    root: &str,
    direction: &str,
    relation: &str,
    depth: usize,
) -> Result<Vec<Neighbor>> {
    let relation = crate::relations::normalize(relation);
    if !crate::relations::known(&relation) {
        return Ok(Vec::new());
    }
    if direction == "both" {
        let mut inbound = revision_neighbors(index, root, "in", &relation, depth)?;
        inbound.extend(revision_neighbors(index, root, "out", &relation, depth)?);
        return Ok(inbound);
    }
    let initial = if relation == "IMPORTS" {
        index
            .symbol(root)?
            .map(|symbol| format!("file:{}", symbol.path))
            .unwrap_or_else(|| root.to_owned())
    } else {
        root.to_owned()
    };
    let outgoing = direction == "out";
    let mut frontier = vec![initial.clone()];
    let mut seen = BTreeSet::from([(initial, String::new())]);
    let mut output = Vec::new();
    for hop in 1..=depth.min(4) {
        let mut next = Vec::new();
        for current in &frontier {
            for edge in index.edges(current, outgoing, &relation)? {
                let target = if outgoing { edge.to_id } else { edge.from_id };
                if !seen.insert((target.clone(), edge.kind.clone())) {
                    continue;
                }
                let Some(symbol) = revision_endpoint(index, &target)? else {
                    continue;
                };
                next.push(target);
                output.push(Neighbor {
                    call_sites: Vec::new(),
                    depth: hop,
                    via_id: (hop > 1).then(|| current.clone()),
                    symbol,
                    direction: direction.into(),
                    relation: edge.kind,
                    line: edge.line,
                    resolution: Some(edge.resolution),
                    confidence: Some(edge.confidence),
                    provenance: edge.provenance,
                });
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    Ok(output)
}

fn failure_percentage(failed: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        100.0 * failed as f64 / total as f64
    }
}

fn visit_graph_records(
    graph: &RevisionGraph,
    body_hash: bool,
    mut emit: impl FnMut(serde_json::Value) -> Result<()>,
    include: impl Fn(&str) -> bool,
    fast: bool,
) -> Result<()> {
    for external in &graph.externals {
        let (kind, value) = if let Some(value) = external.strip_prefix("route:") {
            ("route", value)
        } else if let Some((kind, value)) = external.split_once(':')
            && matches!(
                kind,
                "http" | "channel" | "tool" | "grpc" | "graphql" | "trpc" | "config" | "resource"
            )
        {
            (kind, value)
        } else {
            ("import", external.as_str())
        };
        emit(serde_json::json!({
            "record_type": "external",
            "id": format!("external:{kind}:{value}"),
            "kind": kind,
            "value": value,
        }))?;
    }
    for symbol in &graph.symbols {
        emit(revision_symbol_record(symbol, body_hash))?;
    }
    let symbol_paths: std::collections::HashMap<_, _> = graph
        .symbols
        .iter()
        .map(|symbol| (symbol.id.as_str(), symbol.path.as_str()))
        .collect();
    for relation in &graph.relations {
        if !include(&relation.kind) {
            continue;
        }
        let mut record = revision_relation_record(
            relation,
            symbol_paths.get(relation.from_id.as_str()).copied(),
            symbol_paths.get(relation.to_id.as_str()).copied(),
        );
        if fast {
            record.as_object_mut().unwrap().remove("provenance");
        }
        emit(record)?;
    }
    Ok(())
}

fn revision_symbol_record(symbol: &RevSymbol, body_hash: bool) -> serde_json::Value {
    let mut record = serde_json::json!({
        "record_type": "symbol",
        "id": symbol.id,
        "kind": symbol.kind,
        "name": symbol.name,
        "qualified": symbol.qualified,
        "path": symbol.path,
        "start": symbol.start,
        "end": symbol.end,
        "signature": symbol.signature,
        "is_test": symbol.is_test,
        "language": symbol.language,
    });
    if body_hash {
        record["body_hash"] = serde_json::json!(symbol.body_hash);
    }
    record
}

fn revision_relation_record(
    relation: &RevRelation,
    from: Option<&str>,
    to: Option<&str>,
) -> serde_json::Value {
    let mut record = serde_json::json!({
        "record_type": "relation",
        "from_id": relation.from_id,
        "to_id": relation.to_id,
        "type": relation.kind,
        "line": relation.line,
        "resolution": relation.resolution,
        "confidence": relation.confidence,
        "provenance": relation.provenance,
    });
    attach_flow_evidence(&mut record, from, to);
    record
}

fn working_call_record(
    from: &str,
    to: &str,
    line: i64,
    resolution: Option<&str>,
    confidence: Option<f64>,
) -> serde_json::Value {
    serde_json::json!({
        "record_type": "relation",
        "from_id": from,
        "to_id": to,
        "type": "CALLS",
        "line": line,
        "resolution": resolution,
        "confidence": confidence,
        "provenance": provenance::from_resolution(resolution, confidence),
    })
}

fn attach_flow_evidence(record: &mut serde_json::Value, from: Option<&str>, to: Option<&str>) {
    if record["type"] != "DATA_FLOWS" {
        return;
    }
    let (kind, path) = match record["resolution"].as_str() {
        Some("return_flow") => ("return_flow", to),
        Some("argument_flow") => ("argument_flow", from),
        _ => return,
    };
    if let Some(path) = path {
        let line = record["line"].as_u64();
        record["evidence"] = serde_json::json!([{
            "kind": kind,
            "file_path": path,
            "start_line": line,
            "end_line": line,
        }]);
    }
}

fn snapshot_file(path: &str, digest: &str) -> serde_json::Value {
    serde_json::json!({
        "record_type": "file",
        "id": format!("file:{path}"),
        "path": path,
        "digest": digest,
        "language": identity::language(path),
    })
}

fn source_warning(path: &str, code: &str, message: &str) -> HealthDiagnostic {
    HealthDiagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
        effect_scope: "file".into(),
    }
}

#[derive(Clone, Copy)]
struct Declaration<'a> {
    path: &'a str,
    qualified: &'a str,
    name: &'a str,
    id: &'a str,
    start: u64,
    end: u64,
}
struct StructuralEdge<'a> {
    kind: &'static str,
    from: &'a str,
    to: &'a str,
    line: u64,
}
impl StructuralEdge<'_> {
    fn record(&self, fast: bool) -> serde_json::Value {
        let mut record = serde_json::json!({
            "record_type": "relation", "type": self.kind,
            "from_id": if self.kind == "DEFINES" {format!("file:{}", self.from)} else {self.from.to_owned()},
            "to_id": self.to, "line": self.line, "resolution": "exact", "confidence": 1.0,
        });
        if !fast {
            record["provenance"] = serde_json::json!(Provenance::Extracted);
        }
        record
    }
}

/// Both snapshot views use the same file and qualified-name ownership rules.
fn structure<'a>(
    symbols: impl Iterator<Item = Declaration<'a>> + Clone,
) -> Vec<StructuralEdge<'a>> {
    let mut owners = BTreeMap::new();
    for s in symbols.clone() {
        owners
            .entry((s.path, s.qualified))
            .or_insert_with(Vec::new)
            .push(s);
    }
    let mut relations = Vec::new();
    for Declaration {
        path,
        qualified,
        name,
        start,
        end,
        id,
    } in symbols
    {
        let mut emit = |kind, from| {
            relations.push(StructuralEdge {
                kind,
                from,
                to: id,
                line: start,
            })
        };
        emit("DEFINES", path);
        // Strip the actual symbol name. Quoted names and some qualified names
        // can themselves include a namespace separator.
        let Some(owner) = qualified
            .strip_suffix(name)
            .and_then(|prefix| prefix.strip_suffix("::"))
            .or_else(|| {
                let family = crate::lang::Family::of(Path::new(path))?;
                match family {
                    crate::lang::Family::Julia => {
                        crate::lang::julia::structural_owner(qualified, name)
                    }
                    _ => crate::lang::beam::structural_owner(family, qualified, name),
                }
            })
        else {
            continue;
        };
        let Some(candidates) = owners.get(&(path, owner)) else {
            continue;
        };
        // Repeated declarations can share a qualified name. Attach only to a
        // unique enclosing declaration or a unique detached owner.
        let mut enclosing = candidates
            .iter()
            .filter(|candidate| candidate.start <= start && candidate.end >= end);
        let parent = match (enclosing.next(), enclosing.next(), candidates.as_slice()) {
            (Some(parent), None, _) => Some(*parent),
            (None, None, [parent]) => Some(*parent),
            _ => None,
        };
        if let Some(parent) = parent {
            emit("CONTAINS", parent.id);
        }
    }
    relations
}

fn record_structure(records: &[serde_json::Value]) -> Vec<StructuralEdge<'_>> {
    structure(
        records
            .iter()
            .filter(|r| r["record_type"] == "symbol")
            .map(|r| Declaration {
                path: r["path"].as_str().unwrap(),
                qualified: r["qualified"].as_str().unwrap(),
                name: r["name"].as_str().unwrap(),
                id: r["id"].as_str().unwrap(),
                start: r["start"].as_u64().unwrap(),
                end: r["end"].as_u64().unwrap(),
            }),
    )
}

fn apply_profile(
    mut records: Vec<serde_json::Value>,
    profile: IndexProfile,
) -> Vec<serde_json::Value> {
    let structural = record_structure(&records)
        .iter()
        .map(|e| e.record(false))
        .collect::<Vec<_>>();
    // Keep the summary as the last record.
    let summary = records.pop();
    records.extend(structural);
    records.extend(summary);
    let allowed = profile.relation_set();
    let mut values = Vec::new();
    let mut relation_counts = serde_json::Map::new();
    let mut referenced_external = BTreeSet::new();
    for mut record in records {
        match record.get("record_type").and_then(|value| value.as_str()) {
            Some("relation") => {
                let Some(kind) = record.get("type").and_then(|value| value.as_str()) else {
                    continue;
                };
                if !allowed.contains(&kind) {
                    continue;
                }
                if let Some(target) = record.get("to_id").and_then(|value| value.as_str())
                    && target.starts_with("external:")
                {
                    referenced_external.insert(target.to_owned());
                }
                count_relation(&mut relation_counts, kind);
                if profile == IndexProfile::Fast
                    && let Some(object) = record.as_object_mut()
                {
                    object.remove("provenance");
                }
                values.push(record);
            }
            Some("unresolved_call") if profile != IndexProfile::Full => {}
            Some("header") | Some("summary") => values.push(record),
            Some("external") => {
                values.push(record);
            }
            _ => values.push(record),
        }
    }
    values.retain(|value| {
        value.get("record_type").and_then(|item| item.as_str()) != Some("external")
            || value
                .get("id")
                .and_then(|item| item.as_str())
                .is_some_and(|id| referenced_external.contains(id))
    });
    for value in &mut values {
        if value["record_type"] == "header" || value["record_type"] == "summary" {
            profile_metadata(value, profile, &relation_counts);
        }
    }
    values
}

fn count_relation(counts: &mut serde_json::Map<String, serde_json::Value>, kind: &str) {
    let next = counts.get(kind).and_then(|n| n.as_u64()).unwrap_or(0) + 1;
    counts.insert(kind.to_owned(), serde_json::json!(next));
}

fn profile_metadata(
    value: &mut serde_json::Value,
    profile: IndexProfile,
    relation_counts: &serde_json::Map<String, serde_json::Value>,
) {
    let allowed = profile.relation_set();
    let relation_set = allowed
        .iter()
        .map(|kind| serde_json::Value::String((*kind).into()))
        .collect::<Vec<_>>();
    let skipped = profile
        .skipped_relation_families()
        .into_iter()
        .map(serde_json::Value::String)
        .collect::<Vec<_>>();
    value["profile"] = serde_json::json!(profile.as_str());
    value["profile_limits"] = profile_limits(profile);
    value["relation_set"] = serde_json::Value::Array(relation_set);
    value["skipped_relation_families"] = serde_json::Value::Array(skipped);
    if let Some(features) = value.get_mut("schema_features")
        && let Some(items) = features.as_array_mut()
        && !items.iter().any(|item| item == "index_profile")
    {
        items.push(serde_json::json!("index_profile"));
    }
    if value["record_type"] == "header" {
        value["relation_counts"] = serde_json::Value::Object(relation_counts.clone());
        if profile == IndexProfile::SyntaxOnly {
            for key in [
                "calls_total",
                "calls_resolved",
                "calls_unresolved",
                "internal_calls_total",
                "internal_calls_resolved",
                "external_calls_total",
                "external_calls_resolved",
            ] {
                value[key] = serde_json::json!(0);
            }
            value["resolution_rate"] = serde_json::json!(1.0);
            value["internal_resolution_rate"] = serde_json::json!(1.0);
            value["external_resolution_rate"] = serde_json::json!(1.0);
        }
    } else {
        value["relations"] = serde_json::Value::Object(relation_counts.clone());
    }
}

fn write_snapshot_record(output: &mut impl Write, record: &serde_json::Value) -> Result<()> {
    serde_json::to_writer(&mut *output, record)?;
    output.write_all(b"\n")?;
    Ok(())
}

fn append_ndjson_line(output: &mut String, record: &serde_json::Value) {
    use std::fmt::Write;
    writeln!(output, "{record}").expect("writing to a String");
}

fn snapshot_ndjson(values: impl IntoIterator<Item = serde_json::Value>) -> String {
    let mut snapshot = String::new();
    for record in values {
        append_ndjson_line(&mut snapshot, &record);
    }
    snapshot
}

fn profile_limits(profile: IndexProfile) -> serde_json::Value {
    match profile {
        IndexProfile::Full => serde_json::json!({
            "evidence": "full",
            "call_resolution": "full",
        }),
        IndexProfile::Fast => serde_json::json!({
            "evidence": "omitted",
            "call_resolution": "shallow",
            "call_coverage": "unmeasured",
        }),
        IndexProfile::SyntaxOnly => serde_json::json!({
            "evidence": "none",
            "call_resolution": "none",
        }),
    }
}

fn filter_snapshot_records(
    records: Vec<serde_json::Value>,
    mut keep: impl FnMut(&serde_json::Value) -> bool,
) -> String {
    snapshot_ndjson(records.into_iter().filter(|record| keep(record)))
}

fn match_edge_record(
    record: &serde_json::Value,
    from: Option<&str>,
    to: Option<&str>,
    relation: Option<&str>,
) -> bool {
    record["record_type"] == "relation"
        && relation.is_none_or(|want| record["type"].as_str() == Some(want))
        && from.is_none_or(|want| record["from_id"].as_str() == Some(want))
        && to.is_none_or(|want| record["to_id"].as_str() == Some(want))
}

fn neighbor_sql(relation: &str, direction: &str) -> &'static str {
    if relation == "CALLS" {
        if direction == "out" {
            "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                    COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence,c.col
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? AND f.path=? AND s.qualified=?
               AND (s.stable_id=? OR COALESCE(s.stable_id,'')='')"
        } else {
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence,c.col
             FROM code_call c
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             WHERE tf.project=? AND tf.path=? AND t.qualified=?
               AND (t.stable_id=? OR COALESCE(t.stable_id,'')='')"
        }
    } else if direction == "out" {
        "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence
         FROM code_rel c
         JOIN code_symbol s ON s.id=c.src
         JOIN code_file f ON f.id=s.file
         JOIN code_symbol t ON t.id=c.target
         JOIN code_file tf ON tf.id=t.file
         WHERE f.project=? AND f.path=? AND s.qualified=? AND c.kind=?"
    } else {
        "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence
         FROM code_rel c
         JOIN code_symbol t ON t.id=c.target
         JOIN code_file tf ON tf.id=t.file
         JOIN code_symbol s ON s.id=c.src
         JOIN code_file f ON f.id=s.file
         WHERE tf.project=? AND tf.path=? AND t.qualified=? AND c.kind=?"
    }
}
