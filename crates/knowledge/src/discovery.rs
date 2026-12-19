//! Derive reviewable proposals from indexed operations. Neither rules nor
//! the optional model see expected answers, documentation or test labels.
use crate::KnowledgeStore;
use crate::domain::*;
use crate::extract::{make_relation, read_project_file};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path},
};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Fact {
    #[serde(default)]
    pub id: String,
    pub line: usize,
    #[serde(default)]
    pub col: usize,
    pub kind: String,
    pub detail: String,
    pub nested: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub pattern: String,
    pub statement: String,
    pub fact_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Operation {
    #[serde(skip)]
    pub(crate) row_id: i64,
    pub symbol: String,
    pub operation: String,
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub source_digest: String,
    pub facts: Vec<Fact>,
    pub candidates: Vec<Candidate>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub reason: &'static str,
    pub candidate: Candidate,
}

impl Operation {
    pub fn key(&self) -> String {
        let shape: Vec<_> = self
            .facts
            .iter()
            .map(|f| (&f.kind, &f.detail, f.line, f.nested, &f.conditions))
            .collect();
        content_digest(&[
            "facts-v2",
            &self.symbol,
            &self.path,
            &self.source_digest,
            &serde_json::to_string(&shape).expect("serializable facts"),
        ])
    }

    pub fn validate(&self, c: &Candidate) -> Result<()> {
        ensure!(
            !c.fact_ids.is_empty() && c.fact_ids.len() <= 12,
            "missing or excessive fact references"
        );
        let ids: BTreeSet<_> = c.fact_ids.iter().map(String::as_str).collect();
        ensure!(
            ids.len() == c.fact_ids.len()
                && ids.iter().all(|id| self.facts.iter().any(|f| f.id == *id)),
            "invalid fact reference"
        );
        ensure!(
            !c.statement.trim().is_empty()
                && c.statement.chars().count() <= 320
                && !c.statement.chars().any(char::is_control)
                && !memora_storage::sensitive(&c.statement),
            "invalid statement"
        );
        Ok(())
    }

    fn propose(&mut self, pattern: &str, statement: String, ids: Vec<String>) {
        let c = Candidate {
            pattern: pattern.to_owned(),
            statement,
            fact_ids: ids,
        };
        if self.validate(&c).is_ok() {
            self.candidates.push(c)
        }
    }
}

pub(crate) fn current_file(project: &str, path: &str, digest: &str) -> bool {
    let root = Path::new(project);
    let Some((_, expected)) = digest.split_once(':') else {
        return false;
    };
    read_project_file(root, &root.join(path))
        .ok()
        .flatten()
        .is_some_and(|text| blake3::hash(text.as_bytes()).to_hex().as_str() == expected)
}

pub(crate) fn current(store: &KnowledgeStore<'_>, node: &Node) -> bool {
    if node.provenance.source.starts_with("claim:boundary/") && node.path.is_none() {
        return crate::boundaries::proof::current(store, node);
    }
    let project = store.project();
    !node.is_code_claim()
        || node
            .path
            .as_deref()
            .is_some_and(|p| current_file(project, p, &node.source_digest))
}

pub(crate) fn test_current(project: &str, relation: &Relation, test: &Node) -> bool {
    test.path
        .as_deref()
        .is_some_and(|p| current_file(project, p, &relation.source_digest))
}

/// Read the full index, independent of the display sample. Scope is only a
/// path filter. File content is checked once per file before using its facts.
pub fn operations(store: &KnowledgeStore<'_>, scope: &str) -> Result<Vec<Operation>> {
    let scope = Path::new(scope);
    ensure!(
        scope
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "expected a project-relative scope"
    );
    let db = store.connection();
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='facts')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(vec![]);
    }
    let mut stmt = db.prepare(
        "SELECT s.id,s.stable_id,s.qualified,f.path,s.first_line,s.last_line,f.digest,s.facts
         FROM code_symbol s JOIN code_file f ON s.file=f.id
         WHERE f.project=? AND s.is_test=0 AND s.facts!='[]' AND s.stable_id!=''
         ORDER BY f.path,s.first_line,s.stable_id",
    )?;
    let mut rows = stmt.query([store.project()])?;
    let mut out = vec![];
    let mut files = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(3)?;
        if !Path::new(&path).starts_with(scope) || memora_storage::sensitive(&path) {
            continue;
        }
        let source_digest: String = row.get(6)?;
        if !*files
            .entry(path.clone())
            .or_insert_with(|| current_file(store.project(), &path, &source_digest))
        {
            continue;
        }
        let mut op = Operation {
            row_id: row.get(0)?,
            symbol: row.get(1)?,
            operation: row.get(2)?,
            path,
            start: row.get::<_, u32>(4)? as usize,
            end: row.get::<_, u32>(5)? as usize,
            source_digest,
            facts: serde_json::from_str(&row.get::<_, String>(7)?)?,
            candidates: vec![],
            diagnostics: vec![],
        };
        if memora_storage::sensitive(&op.operation) {
            continue;
        }
        let key = op.key();
        for (i, f) in op.facts.iter_mut().enumerate() {
            f.id = format!("{}-{}", &key[..10], i + 1);
        }
        patterns(&mut op);
        triage(&mut op);
        out.push(op);
    }
    Ok(out)
}

// Retain every raw match for audit. Rank by the evidence shape, never by
// project vocabulary. A single mechanical check is weak without a policy
// predicate, state transition or independently observed side effect.
fn triage(op: &mut Operation) {
    let effect = op
        .facts
        .iter()
        .any(|f| matches!(f.kind.as_str(), "write" | "event" | "mapping"));
    let mut seen = BTreeSet::new();
    for c in std::mem::take(&mut op.candidates) {
        let f = op
            .facts
            .iter()
            .find(|f| c.fact_ids.contains(&f.id))
            .expect("validated candidate");
        let reason = match c.pattern.as_str() {
            _ if !seen.insert((c.pattern.clone(), c.statement.clone())) => Some("duplicate"),
            "checks" | "branch_check"
                if c.fact_ids.len() == 1
                    && f.kind == "guard"
                    && matches!(
                        f.detail.as_str(),
                        "ensure" | "verify" | "validate" | "check"
                    ) =>
            {
                Some("unspecified_guard")
            }
            "branch" if f.kind != "reject_if" => Some("control_flow"),
            "selection" => Some("read_filter"),
            "mapping" if !f.detail.contains("match (") && !f.detail.contains(" if ") => {
                Some("simple_mapping")
            }
            "conditional_write"
                if !f
                    .detail
                    .to_ascii_uppercase()
                    .split_once(" WHERE ")
                    .is_some_and(|(_, w)| {
                        w.contains(" AND ") || w.contains(" OR ") || w.contains(" IN ")
                    }) =>
            {
                Some("single_predicate")
            }
            "checks" | "branch_check" | "branch"
                if f.kind != "guard"
                    && c.fact_ids.len() == 1
                    && !f
                        .conditions
                        .iter()
                        .any(|cond| cond.contains("::") || cond.contains('"'))
                    && (f.detail.contains(".len()")
                        || f.detail.contains(".is_empty()")
                        || f.detail.contains(".starts_with(")
                        || f.detail.contains(".is_file()")
                        || f.detail
                            .split_once("==")
                            .is_some_and(|(_, r)| r.trim().parse::<usize>().is_ok())) =>
            {
                Some("mechanical_check")
            }
            "checks" | "branch_check"
                if !effect
                    && f.kind != "guard"
                    && c.fact_ids.len() == 1
                    && f.conditions.is_empty() =>
            {
                Some("isolated_check")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            op.diagnostics.push(Diagnostic {
                reason,
                candidate: c,
            })
        } else {
            op.candidates.push(c)
        }
    }
}

fn compact(s: &str, n: usize) -> String {
    let mut t = s.chars().take(n).collect::<String>();
    if t.len() < s.len() {
        t.push('…')
    }
    t
}

fn sql(f: &Fact) -> Option<(&str, &str)> {
    f.detail.split_once(' ')
}

fn effect(f: &Fact) -> Option<String> {
    let (_, s) = sql(f)?;
    let mut words = s.split_whitespace();
    let verb = words.next()?.to_ascii_uppercase();
    let table = match verb.as_str() {
        "UPDATE" => words.next()?,
        "INSERT" | "REPLACE" => {
            words.find(|w| w.eq_ignore_ascii_case("into"))?;
            words.next()?
        }
        "DELETE" => {
            words.find(|w| w.eq_ignore_ascii_case("from"))?;
            words.next()?
        }
        _ => return None,
    }
    .split('(')
    .next()?;
    Some(format!("{verb} {table}"))
}

fn patterns(op: &mut Operation) {
    // Work with site order. An early return or a nested branch is evidence
    // of a path, not proof of behaviour on every path.
    let facts = op.facts.clone();
    let direct: Vec<_> = facts.iter().filter(|f| !f.nested).collect();
    let mut guards = vec![];
    let mut ids = vec![];

    let mut tx = BTreeMap::new();
    let mut branches = 0;
    for f in &facts {
        match f.kind.as_str() {
            "mapping" | "reject_other" => {
                op.propose("mapping", compact(&f.detail, 215), vec![f.id.clone()]);
            }
            "requires" | "guard" if f.nested => {
                let condition = if f.conditions.is_empty() {
                    "分支内".to_owned()
                } else {
                    format!("{} ⇒ ", compact(&f.conditions.join(" / "), 110))
                };
                op.propose(
                    "branch_check",
                    format!("{condition}要求 {}", compact(&f.detail, 180)),
                    vec![f.id.clone()],
                );
            }
            "guard" | "requires" if !f.nested && guards.len() < 4 => {
                guards.push(compact(&f.detail, 48));
                ids.push(f.id.clone());
            }
            "reject_if" | "return_if" | "skip_if" if branches < 3 => {
                let action = match f.kind.as_str() {
                    "reject_if" => "拒绝",
                    "skip_if" => "跳过当前项",
                    _ => "提前返回",
                };
                let scope = if f.nested { "该分支中，" } else { "" };
                op.propose(
                    "branch",
                    format!("{scope}满足 {} 时{action}", compact(&f.detail, 175)),
                    vec![f.id.clone()],
                );
                branches += 1;
            }
            "begin" if !f.nested => {
                tx.insert(&f.detail, f);
            }
            "commit" if !f.nested => {
                if let Some(begin) = tx.remove(&f.detail) {
                    let writes: Vec<_> = direct
                        .iter()
                        .copied()
                        .filter(|w| {
                            w.kind == "write"
                                && w.line >= begin.line
                                && w.line <= f.line
                                && sql(w).is_some_and(|(r, _)| r == f.detail)
                        })
                        .collect();
                    let effects: Vec<_> = writes.iter().filter_map(|w| effect(w)).collect();
                    if effects.len() >= 2 && effects.len() <= 10 && effects.len() == writes.len() {
                        let mut refs = vec![begin.id.clone()];
                        refs.extend(writes.iter().map(|w| w.id.clone()));
                        refs.push(f.id.clone());
                        op.propose(
                            "transaction",
                            format!(
                                "同一事务中可见的直接写入包括 {}",
                                compact(&effects.join("、"), 210)
                            ),
                            refs,
                        );
                    }
                }
            }
            "write" => {
                let Some((_, s)) = sql(f) else { continue };
                let upper = s.to_ascii_uppercase();
                if let Some(pos) = upper.find(" WHERE ") {
                    let predicate = &s[pos + 7..];
                    if upper.starts_with("UPDATE ")
                        && upper.contains(" SET ")
                        && !upper[..pos].contains("SELECT ")
                    {
                        let scope = if f.nested { "分支内" } else { "" };
                        op.propose(
                            "conditional_write",
                            format!(
                                "{scope}当 {} 时才可执行 {}",
                                compact(predicate, 120),
                                compact(&s[..pos], 128)
                            ),
                            vec![f.id.clone()],
                        );
                    }
                    if !f.nested && !guards.is_empty() {
                        let mut refs = ids.clone();
                        refs.push(f.id.clone());
                        op.propose(
                            "guarded_write",
                            format!(
                                "{} 前检查 {}，写入条件包含 {}",
                                effect(f).unwrap_or_default(),
                                guards.join("、"),
                                compact(predicate, 100)
                            ),
                            refs,
                        );
                        guards.clear();
                        ids.clear();
                    }
                }
            }
            "event" => {
                let mut refs = vec![f.id.clone()];
                let previous = direct
                    .iter()
                    .rev()
                    .find(|w| w.kind == "write" && w.line < f.line);
                let prefix = if !f.nested
                    && let Some(write) = previous
                    && let Some(action) = effect(write)
                {
                    refs.push(write.id.clone());
                    format!("在 {action} 之后，")
                } else if f.nested {
                    "该分支中，".into()
                } else {
                    String::new()
                };
                op.propose(
                    "event",
                    format!("{prefix}事件调用为 {}", compact(&f.detail, 160)),
                    refs,
                );
            }
            "select" => {
                let Some((_, s)) = sql(f) else { continue };
                let upper = s.to_ascii_uppercase();
                if let (Some(from), Some(pred)) = (upper.find(" FROM "), upper.find(" WHERE "))
                    && from < pred
                    && !upper[..from].contains("(SELECT")
                    && !upper.contains(" SELECT ")
                    && (upper[pred..].contains(" AND ") || upper[pred..].contains(" OR "))
                {
                    op.propose(
                        "selection",
                        format!("读取条件为 {}", compact(&s[from + 1..], 200)),
                        vec![f.id.clone()],
                    );
                }
            }
            _ => {}
        }
    }

    if !guards.is_empty() {
        op.propose(
            "checks",
            format!("执行路径中检查 {}", guards.join("、")),
            ids,
        )
    }
}

pub(crate) struct Claim {
    pub rule: Node,
    pub implementation: Relation,
    pub tests: Vec<Relation>,
}

pub(crate) fn discover(
    store: &KnowledgeStore<'_>,
    nodes: &BTreeMap<String, Node>,
    ops: &[Operation],
) -> Result<Vec<Claim>> {
    let mut claims = vec![];
    let mut reviewed=store.connection().prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM knowledge_review WHERE project=? AND target_id=? AND target_digest=?)"
    )?;
    for op in ops {
        let implementation = node_id(store.project(), NodeKind::CodeSymbol, &op.symbol);
        if !nodes.contains_key(&implementation) {
            continue;
        }
        let mut proposals: Vec<_> = op
            .candidates
            .iter()
            .cloned()
            .map(|c| (c, Origin::StaticAnalysis, String::new(), false))
            .collect();
        // A ranking change must not silently withdraw a human decision.
        for d in &op.diagnostics {
            proposals.push((
                d.candidate.clone(),
                Origin::StaticAnalysis,
                String::new(),
                true,
            ));
        }
        let cached = crate::inference::cached(store, op)?;
        proposals.extend(
            cached
                .into_iter()
                .map(|(model, c)| (c, Origin::Model, format!("model={model} · "), false)),
        );
        for (c, origin, attribution, diagnostic) in proposals {
            let facts = op
                .facts
                .iter()
                .filter(|f| c.fact_ids.contains(&f.id))
                .collect::<Vec<_>>();
            let evidence = format!(
                "{attribution}{} · {} · {}",
                op.operation,
                op.path,
                facts
                    .iter()
                    .map(|f| format!(
                        "{}:{} {} {}{}",
                        f.id,
                        f.line,
                        f.kind,
                        if f.conditions.is_empty() {
                            String::new()
                        } else {
                            format!("[{}] ", compact(&f.conditions.join(" / "), 115))
                        },
                        compact(&f.detail, 220)
                    ))
                    .collect::<Vec<_>>()
                    .join(" · ")
            );
            let digest = content_digest(&[
                &op.key(),
                origin.as_str(),
                &c.pattern,
                &c.statement,
                &evidence,
            ]);
            let source = format!(
                "claim:{}:{}-{}#{}@{}",
                op.path, op.start, op.end, c.pattern, digest
            );
            let name = format!("{} · {}", op.operation, c.pattern);
            let kind = match c.pattern.as_str() {
                "entity" | "term" => NodeKind::Concept,
                "context" | "aggregate" => NodeKind::Component,
                "event" if origin == Origin::Model => NodeKind::Concept,
                _ => NodeKind::Rule,
            };
            let id = node_id_from(store.project(), kind, &name, &source);
            if diagnostic
                && !reviewed.query_row(params![store.project(), id, digest], |r| {
                    r.get::<_, bool>(0)
                })?
            {
                continue;
            }
            let relation = make_relation(
                store.project(),
                if kind == NodeKind::Rule {
                    RelationKind::EnforcedBy
                } else {
                    RelationKind::RealizedBy
                },
                &id,
                &implementation,
                source.clone(),
                evidence.clone(),
                &op.source_digest,
                Modality::Inferred,
                0.75,
                ReviewState::Approved,
                Origin::StaticAnalysis,
            );
            let rule = Node {
                id,
                kind,
                name,
                summary: c.statement,
                aliases: vec![
                    op.operation.clone(),
                    op.operation.replace("::", "."),
                    c.pattern,
                ],
                provenance: Provenance {
                    source,
                    evidence,
                    scope: store.project().into(),
                    modality: Modality::Hypothesis,
                    confidence: if origin == Origin::Model { 0.5 } else { 0.75 },
                    review_state: ReviewState::Pending,
                    origin,
                },
                digest,
                source_digest: op.source_digest.clone(),
                path: Some(op.path.clone()),
                symbol_id: None,
                memory_id: None,
                updated_at: 0,
            };
            if rule.provenance.validate().is_err() {
                continue;
            }
            let tests = test_sites(store, nodes, op, &rule)?;
            claims.push(Claim {
                rule,
                implementation: relation,
                tests,
            });
        }
    }
    Ok(claims)
}

// Tests never generate implementation facts. A resolved call followed by an
// assertion supplies a separate proposal, not a passing execution result.
fn test_sites(
    store: &KnowledgeStore<'_>,
    nodes: &BTreeMap<String, Node>,
    op: &Operation,
    rule: &Node,
) -> Result<Vec<Relation>> {
    let mut stmt=store.connection().prepare_cached(
        "SELECT s.stable_id,s.facts,min(c.line) FROM code_call c JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.is_test=1 AND c.target=?
         GROUP BY s.id ORDER BY s.stable_id LIMIT 8")?;
    let rows = stmt.query_map(params![store.project(), op.row_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, u32>(2)?,
        ))
    })?;
    let mut edges = vec![];
    for row in rows {
        let (stable, raw, line) = row?;
        let Some(test) = nodes.get(&node_id(store.project(), NodeKind::CodeSymbol, &stable)) else {
            continue;
        };
        let Some(path) = test.path.as_deref() else {
            continue;
        };
        let assertions: Vec<Fact> = serde_json::from_str(&raw)?;
        let relevant: Vec<_> = assertions
            .iter()
            .filter(|f| f.line >= line as usize)
            .take(6)
            .map(|f| format!("{} {}", f.line, compact(&f.detail, 120)))
            .collect();
        if relevant.is_empty() || !current_file(store.project(), path, &test.source_digest) {
            continue;
        }
        edges.push(make_relation(
            store.project(),
            RelationKind::AssertedByTest,
            &rule.id,
            &test.id,
            format!("test:{path}:{line}@{}", test.source_digest),
            format!(
                "{} · 待核对断言 · {}",
                test.aliases.first().unwrap_or(&test.name),
                relevant.join(" · ")
            ),
            &test.source_digest,
            Modality::Inferred,
            0.45,
            ReviewState::Pending,
            Origin::StaticAnalysis,
        ));
    }
    Ok(edges)
}
