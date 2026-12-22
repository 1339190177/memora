//! Bounded static paths, physical data access and reviewable boundary hypotheses.
//! Traverse resolved identities. Neither names of directories nor the number
//! of expected contexts participate in grouping.
mod applicability;
mod grouping;
pub mod invariants;
pub(crate) mod proof;
mod sql;
use crate::{Fact, KnowledgeStore, Operation, content_digest, discovery::current_file};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    path::Path,
};

/// Resolve the receiver and direct table accesses at one syntactic site.
/// This intentionally excludes transitive paths through other functions.
pub fn table_accesses(fact: &Fact) -> Option<(&str, Set<(String, bool)>)> {
    if !matches!(fact.kind.as_str(), "write" | "select") {
        return None;
    }
    let (receiver, sql) = fact.detail.split_once(' ')?;
    Some((receiver, sql::tables(sql)))
}

#[derive(Default, Serialize)]
pub struct Architecture {
    pub symbols: Map<String, Location>,
    pub paths: Map<String, ExecutionPath>,
    pub matrix: Map<String, Entity>,
    pub aggregates: Vec<Boundary>,
    pub invariants: Vec<invariants::Invariant>,
    pub contexts: Vec<Boundary>,
    pub coverage: Coverage,
}

#[derive(Default, Serialize)]
pub struct Coverage {
    pub functions: usize,
    pub linked_calls: usize,
    pub cycles: usize,
    pub depth_cuts: usize,
    pub budget_cuts: usize,
    pub retained: usize,
    pub diagnostics: Map<String, usize>,
}
#[derive(Serialize)]
pub struct Location {
    pub operation: String,
    pub path: String,
    pub line: usize,
    pub digest: String,
    pub public: bool,
}
#[derive(Clone, Serialize)]
pub struct Step {
    pub target: String,
    pub line: usize,
    pub col: usize,
    pub resolution: String,
    pub confidence: f64,
    pub conditions: Vec<String>,
    pub nested: bool,
    pub transaction_parameter: Option<String>,
}
#[derive(Serialize)]
pub struct ExecutionPath {
    pub entry: String,
    pub steps: Vec<Step>,
    pub facts: Vec<String>,
}
impl ExecutionPath {
    pub fn target(&self) -> &str {
        self.steps.last().map_or(&self.entry, |s| &s.target)
    }
    fn symbols(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.entry.as_str()).chain(self.steps.iter().map(|s| s.target.as_str()))
    }
}
#[derive(Clone, Serialize)]
pub struct Access {
    pub path: String,
    pub fact: String,
    pub conditional: bool,
    pub transaction: Option<Transaction>,
}
#[derive(Clone, Serialize, PartialEq, Eq, Ord, PartialOrd)]
pub struct Transaction {
    pub begin: String,
    pub commit: String,
}
#[derive(Serialize, Default)]
pub struct Entity {
    pub reads: Vec<Access>,
    pub writes: Vec<Access>,
}
#[derive(Serialize, Default)]
pub struct Boundary {
    pub anchor: String,
    pub entities: Set<String>,
    /// Intersection across supporting transactions. Empty for contexts.
    #[serde(skip_serializing_if = "Set::is_empty")]
    pub common_writes: Set<String>,
    pub commands: Set<String>,
    pub mutations: Map<String, Map<String, Vec<Access>>>,
    pub witnesses: Set<String>,
    pub other_writers: Map<String, Set<String>>,
    pub counterexamples: Set<String>,
    pub external_reads: Set<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Flow {
    public: bool,
    params: Vec<Option<String>>,
    sites: Vec<Site>,
    row_checks: Vec<RowCheck>,
    discarded: Vec<Position>,
    shadowed: Set<String>,
}
#[derive(Deserialize)]
struct RowCheck {
    write: Position,
    check: Position,
    binding: String,
    success_branch: Option<String>,
    #[serde(default)]
    branch_end: Option<(usize, usize)>,
    #[serde(default)]
    direct_call: Option<Position>,
}
#[derive(Deserialize)]
struct Site {
    line: usize,
    col: usize,
    args: Vec<Option<String>>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    sql_args: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sql_values: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    literal_args: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    iterator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sql_start: Option<(usize, usize)>,
    nested: bool,
    conditions: Vec<String>,
}
struct Edge {
    site: usize,
    target: String,
    resolution: String,
    confidence: f64,
}
#[derive(Default)]
struct Function<'a> {
    flow: Flow,
    edges: Vec<Edge>,
    facts: &'a [Fact],
}
type Graph<'a> = Map<String, Function<'a>>;
type Position = (usize, usize);
fn pos(f: &Fact) -> Position {
    (f.line, f.col)
}

// A propagated binding is positional. Shadowing, computed arguments, branches
// with nested transaction lifetimes and unpaired commits fail closed.
impl Function<'_> {
    fn transaction(&self, name: &str, at: Position) -> Option<Transaction> {
        if self.flow.shadowed.contains(name) {
            return None;
        }
        let begin = self
            .facts
            .iter()
            .rev()
            .find(|f| f.kind == "begin" && !f.nested && f.detail == name && pos(f) < at)?;
        let commit = self
            .facts
            .iter()
            .find(|f| f.kind == "commit" && !f.nested && f.detail == name && pos(f) > pos(begin))?;
        (at < pos(commit)).then(|| Transaction {
            begin: begin.id.clone(),
            commit: commit.id.clone(),
        })
    }
}

pub fn analyze(store: &KnowledgeStore<'_>, scope: &str, ops: &[Operation]) -> Result<Architecture> {
    let mut out = Architecture::default();
    let db = store.connection();
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='flow')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(out);
    }
    let mut ids = Map::new();
    let mut files = Map::new();
    let mut graph = Graph::new();
    let mut stmt = db.prepare(
        "SELECT s.id,s.stable_id,s.qualified,f.path,s.first_line,f.digest,s.flow
        FROM code_symbol s JOIN code_file f ON s.file=f.id
        WHERE f.project=? AND s.is_test=0 AND s.kind='function' AND s.stable_id!='' AND f.path LIKE '%.rs'",
    )?;
    let mut rows = stmt.query([store.project()])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(3)?;
        let operation: String = row.get(2)?;
        let digest: String = row.get(5)?;
        if !Path::new(&path).starts_with(scope)
            || memora_storage::sensitive(&path)
            || memora_storage::sensitive(&operation)
            || !*files
                .entry(path.clone())
                .or_insert_with(|| current_file(store.project(), &path, &digest))
        {
            continue;
        }
        let stable: String = row.get(1)?;
        let flow: Flow = serde_json::from_str(&row.get::<_, String>(6)?)?;
        ids.insert(row.get::<_, i64>(0)?, stable.clone());
        out.symbols.insert(
            stable.clone(),
            Location {
                operation,
                path,
                line: row.get::<_, u32>(4)? as usize,
                digest,
                public: flow.public,
            },
        );
        graph.insert(
            stable,
            Function {
                flow,
                ..Default::default()
            },
        );
    }
    for op in ops {
        if ids.get(&op.row_id) != Some(&op.symbol)
            || out.symbols[&op.symbol].digest != op.source_digest
        {
            continue;
        }
        graph.get_mut(&op.symbol).unwrap().facts = &op.facts;
        out.coverage.retained += op.candidates.len();
        for d in &op.diagnostics {
            *out.coverage.diagnostics.entry(d.reason.into()).or_default() += 1;
        }
    }
    let mut stmt = db.prepare(
        "SELECT c.caller,c.target,c.line,c.col,c.resolution,c.confidence
        FROM code_call c JOIN code_symbol s ON s.id=c.caller WHERE s.project=? AND c.target IS NOT NULL
        AND c.confidence>=0.65 AND c.resolution NOT IN ('unique_name','heuristic') ORDER BY c.caller,c.line,c.col",
    )?;
    let mut rows = stmt.query([store.project()])?;
    while let Some(row) = rows.next()? {
        let (Some(from), Some(to)) = (
            ids.get(&row.get::<_, i64>(0)?),
            ids.get(&row.get::<_, i64>(1)?),
        ) else {
            continue;
        };
        let at = (
            row.get::<_, u32>(2)? as usize,
            row.get::<_, u32>(3)? as usize,
        );
        let f = graph.get_mut(from).unwrap();
        if let Some(site) = f.flow.sites.iter().position(|s| (s.line, s.col) == at) {
            f.edges.push(Edge {
                site,
                target: to.clone(),
                resolution: row.get(4)?,
                confidence: row.get(5)?,
            });
            out.coverage.linked_calls += 1;
        }
    }
    out.coverage.functions = graph.len();
    // Reserve one visit per root so a dense subgraph cannot hide later direct SQL.
    let mut total = 100_000;
    for root in graph.keys() {
        let mut walk = Walk {
            graph: &graph,
            root,
            out: &mut out,
            steps: vec![],
            budget: 1 + 255.min(total),
        };
        let initial = walk.budget;
        walk.visit(root, None);
        total -= initial - walk.budget - 1;
    }
    grouping::infer(&mut out, ops);
    out.invariants = invariants::infer(&out, &graph);
    Ok(out)
}

struct Walk<'a> {
    graph: &'a Graph<'a>,
    root: &'a str,
    out: &'a mut Architecture,
    steps: Vec<Step>,
    budget: usize,
}
impl Walk<'_> {
    fn visit(&mut self, id: &str, binding: Option<(&str, Transaction)>) {
        if self.budget == 0 {
            self.out.coverage.budget_cuts += 1;
            return;
        }
        self.budget -= 1;
        let f = &self.graph[id];
        let root = self.root;
        let tx = |name: &str, at: Position| {
            if f.flow.shadowed.contains(name) {
                return None;
            }
            if id == root {
                f.transaction(name, at)
            } else {
                binding
                    .as_ref()
                    .filter(|(p, _)| *p == name)
                    .map(|(_, t)| t.clone())
            }
        };
        if !f.facts.is_empty() {
            let path = ExecutionPath {
                entry: self.root.into(),
                steps: self.steps.clone(),
                facts: f.facts.iter().map(|f| f.id.clone()).collect(),
            };
            let key = content_digest(&[&serde_json::to_string(&path).expect("path")]);
            for fact in f
                .facts
                .iter()
                .filter(|f| matches!(f.kind.as_str(), "write" | "select"))
            {
                let Some((receiver, tables)) = table_accesses(fact) else {
                    continue;
                };
                let access = Access {
                    path: key.clone(),
                    fact: fact.id.clone(),
                    transaction: tx(receiver, pos(fact)),
                    conditional: fact.nested || self.steps.iter().any(|s| s.nested),
                };
                for (name, write) in tables {
                    let entity = self.out.matrix.entry(name).or_default();
                    if write {
                        entity.writes.push(access.clone())
                    } else {
                        entity.reads.push(access.clone())
                    }
                }
            }
            self.out.paths.insert(key, path);
        }
        if self.steps.len() == 4 {
            self.out.coverage.depth_cuts += f.edges.len();
            return;
        }
        for edge in &f.edges {
            if edge.target == self.root || self.steps.iter().any(|s| s.target == edge.target) {
                self.out.coverage.cycles += 1;
                continue;
            }
            let site = &f.flow.sites[edge.site];
            let target = &self.graph[&edge.target].flow;
            let next = (site.args.len() == target.params.len())
                .then(|| {
                    site.args.iter().zip(&target.params).find_map(|(a, p)| {
                        let name = p.as_deref()?;
                        if target.shadowed.contains(name) {
                            return None;
                        }
                        Some((name, tx(a.as_deref()?, (site.line, site.col))?))
                    })
                })
                .flatten();
            self.steps.push(Step {
                target: edge.target.clone(),
                line: site.line,
                col: site.col,
                resolution: edge.resolution.clone(),
                confidence: edge.confidence,
                nested: site.nested,
                conditions: site.conditions.clone(),
                transaction_parameter: next.as_ref().map(|(p, _)| p.to_string()),
            });
            self.visit(&edge.target, next);
            self.steps.pop();
        }
    }
}
