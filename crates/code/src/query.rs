//! Working-tree definition, explanation, neighbor and snapshot queries.
use crate::{
    CodeIndex,
    identity::{self, STABLE_ID_VERSION},
    provenance::{self, Provenance},
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct HealthReport {
    pub status: String,
    pub source_files: usize,
    pub indexed_files: usize,
    pub symbols: usize,
    pub resolved_calls: usize,
    pub unresolved_calls: usize,
    pub skipped: usize,
    pub flagged_files: usize,
    pub flagged_percentage: f64,
    pub threshold_percentage: f64,
    pub parse_cache_entries: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Capabilities {
    pub semantic_languages: Vec<String>,
    pub inventory_only_languages: Vec<String>,
    pub relation_types: Vec<String>,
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
}

#[derive(Clone, Debug, Serialize)]
pub struct ExplainResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub callers: Vec<Neighbor>,
    pub callees: Vec<Neighbor>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NeighborResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub neighbors: Vec<Neighbor>,
}

impl CodeIndex<'_> {
    pub fn def(&self, name: &str, file: Option<&str>) -> Result<DefResult> {
        self.refresh()?;
        Ok(DefResult {
            query: name.into(),
            definitions: self.lookup(name, file)?,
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
        })
    }

    pub fn snapshot_ndjson(&self) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        lines.push(serde_json::json!({
            "record_type": "header",
            "schema_version": "1.0",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
        }));
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=? ORDER BY path")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            lines.push(serde_json::json!({
                "record_type": "file",
                "id": format!("file:{path}"),
                "path": path,
                "digest": row.get::<_, String>(1)?,
                "language": identity::language(&path),
            }));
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
                lines.push(serde_json::json!({
                    "record_type": "external",
                    "id": format!("external:import:{module}"),
                    "kind": "import",
                    "value": module,
                }));
            }
        }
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
            lines.push(serde_json::json!({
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
            }));
        }
        let mut calls = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,tf.path,t.qualified,t.kind,c.line,c.resolution,c.confidence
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
            let from_id = identity::stable_id(
                &from_path,
                &row.get::<_, String>(2)?,
                &row.get::<_, String>(1)?,
            );
            let to_id = match row.get::<_, Option<String>>(3)? {
                Some(path) => identity::stable_id(
                    &path,
                    &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    &row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                ),
                None => format!("unresolved:{}", row.get::<_, String>(1)?),
            };
            let resolution: Option<String> = row.get(7)?;
            let confidence: Option<f64> = row.get(8)?;
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "CALLS",
                "line": row.get::<_, i64>(6)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            }));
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
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{from_path}"),
                "to_id": to_id,
                "type": "IMPORTS",
                "line": row.get::<_, i64>(3)?,
                "resolution": "import",
                "confidence": 1.0,
                "provenance": Provenance::Extracted,
            }));
        }
        Ok(lines
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n")
    }

    pub fn symbols_ndjson(&self, file: Option<&str>) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        let mut symbols = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,s.qualified",
        )?;
        let mut rows = symbols.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if file.is_some_and(|want| want != path) {
                continue;
            }
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(9)?;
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
                    "signature": row.get::<_, String>(8)?,
                    "is_test": row.get::<_, i64>(7)? != 0,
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

    pub fn edges_ndjson(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        let snapshot = self.snapshot_ndjson()?;
        let mut lines = Vec::new();
        for line in snapshot.lines() {
            let record: serde_json::Value = serde_json::from_str(line)?;
            if record.get("record_type").and_then(|v| v.as_str()) != Some("relation") {
                continue;
            }
            if relation
                .is_some_and(|want| record.get("type").and_then(|v| v.as_str()) != Some(want))
            {
                continue;
            }
            if from.is_some_and(|want| record.get("from_id").and_then(|v| v.as_str()) != Some(want))
            {
                continue;
            }
            if to.is_some_and(|want| record.get("to_id").and_then(|v| v.as_str()) != Some(want)) {
                continue;
            }
            lines.push(record.to_string());
        }
        if lines.is_empty() {
            return Ok(String::new());
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn health(&self) -> Result<HealthReport> {
        let report = self.refresh()?;
        crate::revcache::ensure(self.db)?;
        let indexed_files = self.db.query_row(
            "SELECT count(*) FROM code_file WHERE project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let unresolved_calls = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NULL",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let source_files = indexed_files;
        let flagged_files = 0usize;
        let flagged_percentage = if source_files == 0 {
            0.0
        } else {
            100.0 * flagged_files as f64 / source_files as f64
        };
        let status = if (source_files > 0 && report.symbols == 0) || flagged_percentage >= 5.0 {
            "degraded"
        } else {
            "ok"
        };
        Ok(HealthReport {
            status: status.into(),
            source_files,
            indexed_files,
            symbols: report.symbols,
            resolved_calls: report.linked_calls,
            unresolved_calls,
            skipped: report.skipped,
            flagged_files,
            flagged_percentage,
            threshold_percentage: 5.0,
            parse_cache_entries: crate::revcache::entries(self.db)?,
        })
    }

    pub fn capabilities() -> Capabilities {
        Capabilities {
            semantic_languages: vec![
                "rust".into(),
                "python".into(),
                "javascript".into(),
                "typescript".into(),
            ],
            inventory_only_languages: Vec::new(),
            relation_types: vec!["CALLS".into(), "IMPORTS".into(), "HANDLES_ROUTE".into()],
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
                "revision_parse_cache".into(),
                "impact".into(),
                "snapshot".into(),
                "symbols".into(),
                "edges".into(),
                "health".into(),
            ],
            stable_id_version: STABLE_ID_VERSION.into(),
        }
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

    fn neighbors_of(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        if relation != "CALLS" && relation != "calls" {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut frontier = vec![(symbol.path.clone(), symbol.qualified.clone())];
        let mut seen = std::collections::BTreeSet::new();
        seen.insert((symbol.path.clone(), symbol.qualified.clone()));
        for _ in 0..depth.min(4) {
            let mut next = Vec::new();
            for (current_path, current) in &frontier {
                let sql = if direction == "out" {
                    "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                            COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence
                     FROM code_call c
                     JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file
                     JOIN code_symbol t ON t.id=c.target
                     JOIN code_file tf ON tf.id=t.file
                     WHERE f.project=? AND f.path=? AND s.qualified=?"
                } else {
                    "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                            COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence
                     FROM code_call c
                     JOIN code_symbol t ON t.id=c.target
                     JOIN code_file tf ON tf.id=t.file
                     JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file
                     WHERE tf.project=? AND tf.path=? AND t.qualified=?"
                };
                let mut stmt = self.db.prepare(sql)?;
                let mut rows = stmt.query(params![self.project, current_path, current])?;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let qualified: String = row.get(2)?;
                    if !seen.insert((path.clone(), qualified.clone())) {
                        continue;
                    }
                    let kind: String = row.get(3)?;
                    let stored: String = row.get(9)?;
                    let resolution: Option<String> = row.get(11)?;
                    let confidence: Option<f64> = row.get(12)?;
                    let card = SymbolCard {
                        id: if stored.is_empty() {
                            identity::stable_id(&path, &kind, &qualified)
                        } else {
                            stored
                        },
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
                    next.push((path.clone(), qualified));
                    out.push(Neighbor {
                        symbol: card,
                        direction: direction.into(),
                        relation: "CALLS".into(),
                        line: row.get::<_, i64>(10)? as usize,
                        provenance: provenance::from_resolution(resolution.as_deref(), confidence),
                        resolution,
                        confidence,
                    });
                }
            }
            if direction == "both" {
                // handled below
            }
            frontier = next;
        }
        if direction == "both" {
            let mut inbound = self.neighbors_of(symbol, "in", relation, depth)?;
            let mut outbound = self.neighbors_of(symbol, "out", relation, depth)?;
            inbound.append(&mut outbound);
            return Ok(inbound);
        }
        Ok(out)
    }
}
