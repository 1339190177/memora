//! One receipt covers all source bytes cited by a boundary, including wrappers.
//! Keep the full proof for inspection without sending it all to recall.
use super::*;
use crate::domain::*;
use crate::extract::make_relation;
use rusqlite::{OptionalExtension, params};

struct Proposal<'a> {
    kind: &'static str,
    label: &'static str,
    name: String,
    summary: String,
    evidence: String,
    paths: Set<&'a String>,
    commands: Set<&'a String>,
    aliases: Vec<String>,
    extra: Set<&'a str>,
    body: serde_json::Value,
}

pub(crate) fn claims(
    store: &KnowledgeStore<'_>,
    nodes: &Map<String, Node>,
    ops: &[Operation],
) -> Result<Vec<(Node, Vec<Relation>)>> {
    let arch = analyze(store, "", ops)?;
    let indexed: Map<_, _> = ops
        .iter()
        .map(|op| (op.symbol.as_str(), &op.facts))
        .collect();
    let mut result = vec![];
    let project = store.project();
    let mut proposals = vec![];
    for (kind, groups) in [("aggregate", &arch.aggregates), ("context", &arch.contexts)] {
        for g in groups {
            let label = if kind == "aggregate" {
                "聚合"
            } else {
                "限界上下文"
            };
            let name = format!("{} · {kind}", g.anchor);
            let summary = format!(
                "{label}候选 {}，{} 个写操作涉及 {}。{}",
                g.anchor,
                g.commands.len(),
                g.entities.iter().cloned().collect::<Vec<_>>().join("、"),
                if kind == "aggregate" {
                    format!(
                        "样本事务共同写入 {}。",
                        g.common_writes
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("、")
                    )
                } else {
                    "按写入职责分组，业务边界待核实。".to_string()
                }
            );
            let examples = g
                .commands
                .iter()
                .take(4)
                .map(|id| {
                    let loc = &arch.symbols[id];
                    format!("{} ({}:{})", loc.operation, loc.path, loc.line)
                })
                .collect::<Vec<_>>()
                .join("、");
            let evidence = format!(
                "{} · {} · 另有写入入口的表数 {}",
                if kind == "aggregate" {
                    "同一事务绑定"
                } else {
                    "所属类型与主要写表"
                },
                examples,
                g.other_writers.len()
            );
            proposals.push(Proposal {
                kind,
                label,
                name,
                summary,
                evidence,
                paths: g.witnesses.iter().chain(&g.counterexamples).collect(),
                commands: g.commands.iter().collect(),
                aliases: g.entities.iter().cloned().collect(),
                extra: g
                    .other_writers
                    .values()
                    .flatten()
                    .map(String::as_str)
                    .collect(),
                body: serde_json::json!({"boundary":g}),
            });
        }
    }
    for inv in &arch.invariants {
        let kind = "invariant";
        let label = "不变量";
        let table = inv.tables.iter().cloned().collect::<Vec<_>>().join(",");
        let name = format!("{table} · {kind} · {} · {}", inv.kind, inv.constraint);
        let mut summary = format!(
            "候选约束「{}」。支持 {}，差异 {}，待核实 {}。",
            inv.statement,
            inv.supports.len(),
            inv.exceptions.len(),
            inv.unknown.len()
        );
        if !inv.exceptions.is_empty() {
            let count = |kind: &str| {
                inv.exceptions
                    .iter()
                    .filter(|w| w.applicability.as_ref().is_some_and(|s| s.verdict == kind))
                    .count()
            };
            summary.push_str(&format!(
                "差异中可能合理 {}，疑似绕过 {}，需复核 {}。",
                count("likely_exception"),
                count("possible_bypass"),
                count("needs_review")
            ));
        }
        let describe = |items: &[invariants::Observation]| {
            if items.is_empty() {
                return "无".to_owned();
            }
            items
                .iter()
                .take(3)
                .map(|w| {
                    let path = &arch.paths[&w.path];
                    let target = path.target();
                    let line = indexed[target]
                        .iter()
                        .find(|f| f.id == w.fact)
                        .expect("write fact")
                        .line;
                    let label = w.applicability.as_ref().map_or("", |s| match s.verdict {
                        "likely_exception" => " [可能合理]",
                        "possible_bypass" => " [疑似绕过]",
                        _ => " [需复核]",
                    });
                    format!(
                        "{} ({}:{line}){label}",
                        arch.symbols[&path.entry].operation, arch.symbols[target].path
                    )
                })
                .collect::<Vec<_>>()
                .join("、")
        };
        let evidence = format!(
            "支持 {} · 差异 {} · 待核实 {}",
            describe(&inv.supports),
            describe(&inv.exceptions),
            describe(&inv.unknown)
        );
        let paths = inv
            .observations()
            .flat_map(|o| std::iter::once(&o.path).chain(&o.via).chain(&o.entries))
            .chain(&inv.comparisons)
            .collect();
        proposals.push(Proposal {
            kind,
            label,
            name,
            summary,
            evidence,
            paths,
            commands: inv
                .supports
                .iter()
                .map(|o| &arch.paths[&o.path].entry)
                .collect(),
            aliases: inv
                .tables
                .iter()
                .cloned()
                .chain([inv.kind.into(), inv.constraint.clone()])
                .collect(),
            extra: Set::new(),
            body: serde_json::json!({"invariant":inv}),
        });
    }

    for Proposal {
        kind,
        label,
        name,
        summary,
        evidence,
        paths,
        commands,
        aliases: terms,
        extra,
        mut body,
    } in proposals
    {
        let paths: Map<_, _> = paths
            .into_iter()
            .map(|key| (key, &arch.paths[key]))
            .collect();
        let symbols: Set<_> = paths
            .values()
            .flat_map(|p| p.symbols())
            .chain(extra)
            .collect();
        let files: Map<_, _> = symbols
            .iter()
            .map(|id| {
                let location = &arch.symbols[*id];
                (&location.path, &location.digest)
            })
            .collect();
        let facts: Map<_, _> = symbols
            .iter()
            .filter_map(|id| indexed.get(id).map(|f| (id, f)))
            .collect();
        body["paths"] = serde_json::to_value(paths)?;
        body["files"] = serde_json::to_value(files)?;
        body["facts"] = serde_json::to_value(facts)?;
        let proof = serde_json::to_string(&body)?;
        let source_digest = content_digest(&[&proof]);
        let (node_kind, relation_kind) = if kind == "invariant" {
            (NodeKind::Rule, RelationKind::EnforcedBy)
        } else {
            (NodeKind::Component, RelationKind::RealizedBy)
        };
        let digest = content_digest(&[kind, &name, &summary, &evidence, &source_digest]);
        let source = format!("claim:boundary/{kind}@{digest}");
        let id = node_id_from(project, node_kind, &name, &source);
        let provenance = Provenance {
            source: source.clone(),
            evidence,
            scope: project.into(),
            modality: Modality::Hypothesis,
            confidence: if kind == "aggregate" { 0.65 } else { 0.45 },
            review_state: ReviewState::Pending,
            origin: Origin::StaticAnalysis,
        };
        if provenance.validate().is_err() || memora_storage::sensitive(&summary) {
            continue;
        }
        let mut relations = vec![];
        let mut aliases = vec![label.into(), kind.into()];
        aliases.extend(terms);
        for cmd in commands {
            let target = node_id(project, NodeKind::CodeSymbol, cmd);
            let loc = &arch.symbols[cmd];
            aliases.push(loc.operation.clone());
            if nodes.contains_key(&target) {
                relations.push(make_relation(
                    project,
                    relation_kind,
                    &id,
                    &target,
                    source.clone(),
                    format!("{} · {}:{}", loc.operation, loc.path, loc.line),
                    &source_digest,
                    Modality::Inferred,
                    0.65,
                    ReviewState::Approved,
                    Origin::StaticAnalysis,
                ));
            }
        }
        store
            .connection()
            .prepare_cached(
                "INSERT OR IGNORE INTO knowledge_boundary(project,target_id,proof) VALUES(?,?,?)",
            )?
            .execute(params![project, id, proof])?;
        result.push((
            Node {
                id,
                name,
                kind: node_kind,
                summary,
                aliases,
                provenance,
                digest,
                source_digest,
                path: None,
                symbol_id: None,
                memory_id: None,
                updated_at: 0,
            },
            relations,
        ));
    }
    Ok(result)
}

pub(crate) fn inspect(
    store: &KnowledgeStore<'_>,
    node: &Node,
) -> Result<Option<serde_json::Value>> {
    if !node.provenance.source.starts_with("claim:boundary/") {
        return Ok(None);
    }
    let proof = store
        .connection()
        .prepare_cached("SELECT proof FROM knowledge_boundary WHERE project=? AND target_id=?")?
        .query_row(params![store.project(), node.id], |r| r.get::<_, String>(0))
        .optional()?;
    proof.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

pub(crate) fn current(store: &KnowledgeStore<'_>, node: &Node) -> bool {
    let Ok(Some(proof)) = inspect(store, node) else {
        return false;
    };
    let Some(files) = proof.get("files").and_then(|v| v.as_object()) else {
        return false;
    };
    !files.is_empty()
        && content_digest(&[&proof.to_string()]) == node.source_digest
        && files.iter().all(|(path, digest)| {
            digest
                .as_str()
                .is_some_and(|d| current_file(store.project(), path, d))
        })
}
