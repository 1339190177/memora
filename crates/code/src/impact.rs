//! Multi-hop change impact over the resolved working-tree graph.
use crate::{
    CodeIndex,
    diff::{self, RiskScore},
    git::GitRepo,
    provenance::{self, Provenance},
    query::{Neighbor, SymbolCard},
};
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct ImpactReport {
    pub query: String,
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
        let symbol = &definitions[0];
        report.callers = self
            .graph_neighbors(name, file, "CALLS", "in", depth)?
            .neighbors;
        report.callees = self
            .graph_neighbors(name, file, "CALLS", "out", depth)?
            .neighbors;
        report.importers = self.importers_of(symbol)?;
        report.routes = self.routes_of(symbol)?;
        report.type_uses = self
            .graph_neighbors(name, file, "USES_TYPE", "out", 1)?
            .neighbors;
        report.type_consumers = self
            .graph_neighbors(name, file, "USES_TYPE", "in", depth)?
            .neighbors;
        report.implementors = self
            .graph_neighbors(name, file, "IMPLEMENTS", "in", 1)?
            .neighbors;
        report.field_readers = self
            .graph_neighbors(name, file, "READS_FIELD", "in", 1)?
            .neighbors;
        report.field_writers = self
            .graph_neighbors(name, file, "WRITES_FIELD", "in", 1)?
            .neighbors;
        let mut tests = report
            .callers
            .iter()
            .filter(|n| n.symbol.is_test)
            .map(|n| n.symbol.clone())
            .collect::<Vec<_>>();
        for neighbor in self
            .graph_neighbors(name, file, "TESTS", "in", 1)?
            .neighbors
        {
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
