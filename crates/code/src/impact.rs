//! Multi-hop change impact over the resolved working-tree graph.
use crate::{
    CodeIndex,
    diff::{self, RiskScore},
    git::GitRepo,
    provenance::{self, Provenance},
    query::{Neighbor, SymbolCard, revision_lookup, revision_neighbors},
    revision_navigation::Navigation,
};
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct ImpactReport {
    pub query: String,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub definitions: Vec<SymbolCard>,
    pub depth: usize,
    pub callers: Vec<Neighbor>,
    pub callees: Vec<Neighbor>,
    pub importers: Vec<SymbolCard>,
    pub routes: Vec<RouteHit>,
    pub tests: Vec<SymbolCard>,
    pub type_consumers: Vec<Neighbor>,
    pub implementors: Vec<Neighbor>,
    pub field_readers: Vec<Neighbor>,
    pub field_writers: Vec<Neighbor>,
    pub type_uses: Vec<Neighbor>,
    pub siblings: Vec<SymbolCard>,
    pub cochange: Vec<CochangeHit>,
    pub dependents_count: usize,
    pub dependents_evidence: String,
    pub provenance: Provenance,
    pub confidence: f64,
    pub risk: RiskScore,
}

#[derive(Clone, Debug, Serialize)]
pub struct RouteHit {
    pub path: String,
    pub name: String,
    pub route: String,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Serialize)]
pub struct CochangeHit {
    pub path: String,
    pub count: usize,
    pub provenance: Provenance,
}

impl CodeIndex<'_> {
    pub fn impact(&self, name: &str, file: Option<&str>, depth: usize) -> Result<ImpactReport> {
        self.refresh()?;
        let depth = if depth == 0 { 2 } else { depth.min(4) };
        let definitions = self.lookup(name, file)?;
        let mut report = ImpactReport {
            query: name.into(),
            view: "working_tree".into(),
            revision: None,
            definitions: definitions.clone(),
            depth,
            callers: Vec::new(),
            callees: Vec::new(),
            importers: Vec::new(),
            routes: Vec::new(),
            tests: Vec::new(),
            type_consumers: Vec::new(),
            implementors: Vec::new(),
            field_readers: Vec::new(),
            field_writers: Vec::new(),
            type_uses: Vec::new(),
            siblings: Vec::new(),
            cochange: Vec::new(),
            dependents_count: 0,
            dependents_evidence: "graph".into(),
            provenance: Provenance::Ambiguous,
            confidence: 0.0,
            risk: diff::score_risk(&[]),
        };
        if definitions.len() != 1 {
            return Ok(report);
        }
        // The index and root were resolved above. Reuse them for every
        // relation so a single impact request only refreshes the tree once.
        let symbol = &definitions[0];
        report.callers = self.neighbors_of(symbol, "in", "CALLS", depth)?;
        report.callees = self.neighbors_of(symbol, "out", "CALLS", depth)?;
        report.importers = self.importers_of(symbol)?;
        report.routes = self.routes_of(symbol)?;
        report.type_uses = self.neighbors_of(symbol, "out", "USES_TYPE", 1)?;
        report.type_consumers = self.neighbors_of(symbol, "in", "USES_TYPE", depth)?;
        report.implementors = self.neighbors_of(symbol, "in", "IMPLEMENTS", 1)?;
        report.field_readers = self.neighbors_of(symbol, "in", "READS_FIELD", 1)?;
        report.field_writers = self.neighbors_of(symbol, "in", "WRITES_FIELD", 1)?;
        let mut tests = report
            .callers
            .iter()
            .filter(|n| n.symbol.is_test)
            .map(|n| n.symbol.clone())
            .collect::<Vec<_>>();
        for neighbor in self.neighbors_of(symbol, "in", "TESTS", 1)? {
            if !tests.iter().any(|t| t.id == neighbor.symbol.id) {
                tests.push(neighbor.symbol);
            }
        }
        report.tests = tests;
        report.siblings = self.siblings_of(symbol)?;
        if let Ok(repo) = GitRepo::open(self.project)
            && let Ok(pairs) = repo.cochange("HEAD", &symbol.path, 128)
        {
            report.cochange = pairs
                .into_iter()
                .map(|(path, count)| CochangeHit {
                    path,
                    count,
                    provenance: provenance::cochange(),
                })
                .collect();
        }
        report.dependents_count = report.callers.len() + report.importers.len();
        let extracted = report
            .callers
            .iter()
            .filter(|n| n.provenance == Provenance::Extracted)
            .count();
        report.provenance = if report.callers.is_empty() || extracted * 2 >= report.callers.len() {
            Provenance::Extracted
        } else {
            Provenance::Inferred
        };
        report.confidence = if report.callers.is_empty() {
            1.0
        } else {
            extracted as f64 / report.callers.len() as f64
        };
        let mut factors = Vec::new();
        let mut score = report.dependents_count as u32;
        if !report.routes.is_empty() {
            score += 4;
            factors.push(format!(
                "{} HTTP routes reach this symbol",
                report.routes.len()
            ));
        }
        if !report.tests.is_empty() {
            factors.push(format!("{} tests call this symbol", report.tests.len()));
        }
        if report.dependents_count > 0 {
            factors.push(format!(
                "{} graph-backed dependents (callers + importers)",
                report.dependents_count
            ));
        }
        if !report.type_uses.is_empty() {
            factors.push(format!(
                "uses types {}",
                report
                    .type_uses
                    .iter()
                    .map(|n| n.symbol.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !report.type_consumers.is_empty() {
            factors.push(format!("{} type consumers", report.type_consumers.len()));
        }
        if !report.field_writers.is_empty() {
            factors.push(format!("{} field writers", report.field_writers.len()));
        }
        if !report.cochange.is_empty() {
            factors.push(format!(
                "{} files historically change with {}",
                report.cochange.len(),
                symbol.path
            ));
        }
        if factors.is_empty() {
            factors.push("no resolved dependents".into());
        }
        report.risk = RiskScore {
            level: if score >= 8 || !report.routes.is_empty() && report.dependents_count >= 2 {
                "high".into()
            } else if score >= 3 {
                "medium".into()
            } else {
                "low".into()
            },
            score,
            factors,
        };
        Ok(report)
    }

    /// Compute impact against a committed revision without consulting the
    /// mutable working-tree index.
    pub fn impact_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        depth: usize,
    ) -> Result<ImpactReport> {
        let graph = crate::revision_cache::load_projected(
            self.db,
            &GitRepo::open(self.project)?,
            revision,
            &self.revision_paths,
            crate::revision::RevisionDepth::Resolved,
            // Keep all edges traversed below, including external route targets.
            Some(|edge| {
                !edge.to_id.starts_with("unresolved:")
                    && matches!(
                        edge.kind.as_str(),
                        "CALLS"
                            | "USES_TYPE"
                            | "IMPLEMENTS"
                            | "READS_FIELD"
                            | "WRITES_FIELD"
                            | "TESTS"
                            | "HANDLES_ROUTE"
                            | "IMPORTS"
                    )
            }),
            false,
        )?;
        let depth = if depth == 0 { 2 } else { depth.min(4) };
        let definitions = revision_lookup(&graph, name, file)?;
        let mut report = ImpactReport {
            query: name.into(),
            view: "committed_tree".into(),
            revision: Some(graph.rev.clone()),
            definitions: definitions.clone(),
            depth,
            callers: Vec::new(),
            callees: Vec::new(),
            importers: Vec::new(),
            routes: Vec::new(),
            tests: Vec::new(),
            type_consumers: Vec::new(),
            implementors: Vec::new(),
            field_readers: Vec::new(),
            field_writers: Vec::new(),
            type_uses: Vec::new(),
            siblings: Vec::new(),
            cochange: Vec::new(),
            dependents_count: 0,
            dependents_evidence: "committed_tree_graph".into(),
            provenance: Provenance::Ambiguous,
            confidence: 0.0,
            risk: diff::score_risk(&[]),
        };
        if definitions.len() != 1 {
            return Ok(report);
        }
        let symbol = &definitions[0];
        let navigation = Navigation::Graph(&graph);
        report.callers = revision_neighbors(&navigation, &symbol.id, "in", "CALLS", depth)?;
        report.callees = revision_neighbors(&navigation, &symbol.id, "out", "CALLS", depth)?;
        report.type_uses = revision_neighbors(&navigation, &symbol.id, "out", "USES_TYPE", 1)?;
        report.type_consumers =
            revision_neighbors(&navigation, &symbol.id, "in", "USES_TYPE", depth)?;
        report.implementors = revision_neighbors(&navigation, &symbol.id, "in", "IMPLEMENTS", 1)?;
        report.field_readers = revision_neighbors(&navigation, &symbol.id, "in", "READS_FIELD", 1)?;
        report.field_writers =
            revision_neighbors(&navigation, &symbol.id, "in", "WRITES_FIELD", 1)?;
        report.tests = report
            .callers
            .iter()
            .filter(|neighbor| neighbor.symbol.is_test)
            .map(|neighbor| neighbor.symbol.clone())
            .collect();
        for neighbor in revision_neighbors(&navigation, &symbol.id, "in", "TESTS", 1)? {
            if !report
                .tests
                .iter()
                .any(|test| test.id == neighbor.symbol.id)
            {
                report.tests.push(neighbor.symbol);
            }
        }
        report.siblings = graph
            .symbols
            .iter()
            .filter(|candidate| candidate.path == symbol.path && candidate.id != symbol.id)
            .map(crate::query::revision_card)
            .take(32)
            .collect();
        for relation in &graph.relations {
            if relation.from_id != symbol.id || relation.kind != "HANDLES_ROUTE" {
                continue;
            }
            if let Some(route) = relation.to_id.strip_prefix("external:route:") {
                report.routes.push(RouteHit {
                    path: symbol.path.clone(),
                    name: symbol.qualified.clone(),
                    route: route.to_owned(),
                    provenance: relation.provenance,
                });
            }
        }
        for relation in &graph.relations {
            if relation.kind != "IMPORTS" || relation.to_id != format!("file:{}", symbol.path) {
                continue;
            }
            let Some(path) = relation.from_id.strip_prefix("file:") else {
                continue;
            };
            if !report
                .importers
                .iter()
                .any(|existing| existing.path == path)
            {
                report.importers.push(SymbolCard {
                    id: relation.from_id.clone(),
                    path: path.to_owned(),
                    name: path.to_owned(),
                    qualified: path.to_owned(),
                    kind: "file".into(),
                    start: 1,
                    end: 1,
                    signature: String::new(),
                    is_test: false,
                    snippet: String::new(),
                });
            }
        }
        if let Ok(repo) = GitRepo::open(self.project)
            && let Ok(pairs) = repo.cochange_selected(&graph.rev, &symbol.path, 128, |path| {
                graph.files.contains_key(path)
            })
        {
            report.cochange = pairs
                .into_iter()
                .map(|(path, count)| CochangeHit {
                    path,
                    count,
                    provenance: provenance::cochange(),
                })
                .collect();
        }
        report.dependents_count = report.callers.len() + report.importers.len();
        let extracted = report
            .callers
            .iter()
            .filter(|neighbor| neighbor.provenance == Provenance::Extracted)
            .count();
        report.provenance = if report.callers.is_empty() || extracted * 2 >= report.callers.len() {
            Provenance::Extracted
        } else {
            Provenance::Inferred
        };
        report.confidence = if report.callers.is_empty() {
            1.0
        } else {
            extracted as f64 / report.callers.len() as f64
        };
        let mut factors = Vec::new();
        let mut score = report.dependents_count as u32;
        if !report.routes.is_empty() {
            score += 4;
            factors.push(format!(
                "{} HTTP routes reach this symbol",
                report.routes.len()
            ));
        }
        if !report.tests.is_empty() {
            factors.push(format!("{} tests call this symbol", report.tests.len()));
        }
        if report.dependents_count > 0 {
            factors.push(format!(
                "{} committed-tree dependents (callers + importers)",
                report.dependents_count
            ));
        }
        if !report.type_consumers.is_empty() {
            factors.push(format!("{} type consumers", report.type_consumers.len()));
        }
        if !report.field_writers.is_empty() {
            factors.push(format!("{} field writers", report.field_writers.len()));
        }
        if !report.cochange.is_empty() {
            factors.push(format!(
                "{} files historically change with {}",
                report.cochange.len(),
                symbol.path
            ));
        }
        if factors.is_empty() {
            factors.push("no resolved dependents".into());
        }
        report.risk = RiskScore {
            level: if score >= 8 || (!report.routes.is_empty() && report.dependents_count >= 2) {
                "high".into()
            } else if score >= 3 {
                "medium".into()
            } else {
                "low".into()
            },
            score,
            factors,
        };
        Ok(report)
    }

    fn importers_of(&self, symbol: &SymbolCard) -> Result<Vec<SymbolCard>> {
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT src.id,f.path,i.local,i.original
             FROM code_import i
             JOIN code_file src ON src.id=i.file
             JOIN code_file dst ON dst.id=i.target
             JOIN code_file f ON f.id=src.id
             WHERE dst.project=? AND dst.path=?
               AND (i.original=? OR (i.original='*' AND EXISTS (
                    SELECT 1 FROM code_symbol owner
                    JOIN code_call c ON c.caller=owner.id
                    WHERE owner.file=src.id AND c.name=?
               )))
             ORDER BY f.path,i.local",
        )?;
        let mut rows = stmt.query(params![self.project, symbol.path, symbol.name, symbol.name])?;
        let mut imports = Vec::new();
        while let Some(row) = rows.next()? {
            imports.push((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ));
        }
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (file, path, local, original) in imports {
            let needle = if original == "*" {
                symbol.name.as_str()
            } else {
                local.as_str()
            };
            let mut users = self.db.prepare(
                "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                        COALESCE(s.signature,''),COALESCE(s.stable_id,'')
                 FROM code_symbol s
                 JOIN code_file f ON f.id=s.file
                 WHERE s.file=? AND EXISTS (
                    SELECT 1 FROM code_call c WHERE c.caller=s.id AND c.name=?
                 )
                 ORDER BY s.first_line",
            )?;
            let mut found = users.query(params![file, needle])?;
            let mut any = false;
            while let Some(row) = found.next()? {
                any = true;
                let card = card(row)?;
                if seen.insert((card.path.clone(), card.qualified.clone())) {
                    out.push(card);
                }
            }
            if !any && seen.insert((path.clone(), format!("file:{path}"))) {
                out.push(SymbolCard {
                    id: format!("file:{path}"),
                    path: path.clone(),
                    name: path.clone(),
                    qualified: path,
                    kind: "file".into(),
                    start: 1,
                    end: 1,
                    signature: String::new(),
                    is_test: false,
                    snippet: String::new(),
                });
            }
        }
        Ok(out)
    }

    fn routes_of(&self, symbol: &SymbolCard) -> Result<Vec<RouteHit>> {
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.qualified,e.route
             FROM code_endpoint e
             JOIN code_symbol s ON s.id=e.wrapper
             JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND ((f.path=? AND s.qualified=?) OR s.id IN (
                SELECT c.caller FROM code_call c
                JOIN code_symbol t ON t.id=c.target
                JOIN code_file tf ON tf.id=t.file
                WHERE tf.project=? AND tf.path=? AND t.qualified=?
             ))",
        )?;
        let mut rows = stmt.query(params![
            self.project,
            symbol.path,
            symbol.qualified,
            self.project,
            symbol.path,
            symbol.qualified
        ])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(RouteHit {
                path: row.get(0)?,
                name: row.get(1)?,
                route: row.get(2)?,
                provenance: provenance::http_route(),
            });
        }
        Ok(out)
    }

    fn siblings_of(&self, symbol: &SymbolCard) -> Result<Vec<SymbolCard>> {
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''),COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND f.path=? AND s.qualified<>?
             ORDER BY s.first_line LIMIT 32",
        )?;
        let mut rows = stmt.query(params![self.project, symbol.path, symbol.qualified])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(card(row)?);
        }
        Ok(out)
    }
}

fn card(row: &rusqlite::Row<'_>) -> rusqlite::Result<SymbolCard> {
    let path: String = row.get(0)?;
    let kind: String = row.get(3)?;
    let qualified: String = row.get(2)?;
    let stored: String = row.get(9)?;
    Ok(SymbolCard {
        id: if stored.is_empty() {
            crate::identity::stable_id(&path, &kind, &qualified)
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
    })
}
