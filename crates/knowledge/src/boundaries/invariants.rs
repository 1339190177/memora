//! Mine recurring write shapes without treating an unobserved check as a bug.
//! SQL properties count distinct write sites. Protocols count command paths,
//! so multiple wrappers calling one guarded write cannot manufacture consensus.
use super::sql::{Assignment, Update};
use super::*;

#[derive(Serialize)]
pub struct Invariant {
    pub tables: Set<String>,
    pub aggregate: bool,
    #[serde(skip_serializing_if = "Set::is_empty")]
    pub comparisons: Set<String>,
    pub kind: &'static str,
    pub constraint: String,
    pub statement: String,
    pub supports: Vec<Observation>,
    pub exceptions: Vec<Observation>,
    pub unknown: Vec<Observation>,
}
#[derive(Serialize)]
pub struct Observation {
    pub path: String,
    pub fact: String,
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writes_field: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_value: Option<String>,
    pub related: Set<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub via: Set<String>,
    pub entries: Set<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applicability: Option<super::applicability::Scope>,
}
impl Observation {
    fn with_field(mut self, update: &Update, field: &str) -> Self {
        self.allowed_values = update.values.get(field).cloned().unwrap_or_default();
        self.writes_field = Some(update.fields.contains_key(field));
        self.assigned_value = update.literals.get(field).cloned();
        self
    }

    fn new(a: &Access, reason: &'static str) -> Self {
        Self {
            path: a.path.clone(),
            fact: a.fact.clone(),
            reason,
            condition: None,
            allowed_values: vec![],
            assigned_value: None,
            writes_field: None,
            entries: Set::new(),
            applicability: None,
            related: Set::new(),
            via: Set::new(),
        }
    }
}

impl Invariant {
    fn new(
        a: &Architecture,
        table: &str,
        kind: &'static str,
        constraint: String,
        statement: String,
    ) -> Self {
        Self {
            tables: Set::from([table.into()]),
            aggregate: a.aggregates.iter().any(|g| g.anchor == table),
            comparisons: Set::new(),
            kind,
            constraint,
            statement,
            supports: vec![],
            exceptions: vec![],
            unknown: vec![],
        }
    }
    fn repeated(&self, arch: &Architecture) -> bool {
        // A repeated policy needs two independent sources and a majority
        // of the comparable samples. Do not count unknowns as agreement.
        let distinct: Set<_> = self
            .supports
            .iter()
            .map(|s| arch.paths[&s.path].entry.as_str())
            .collect();
        distinct.len() >= 2 && self.supports.len() > self.exceptions.len()
    }
    pub(crate) fn observations(&self) -> impl Iterator<Item = &Observation> {
        self.supports
            .iter()
            .chain(&self.exceptions)
            .chain(&self.unknown)
    }
}

struct SiteUpdate<'a> {
    access: &'a Access,
    update: Option<Update>,
}

pub(super) fn infer(arch: &Architecture, graph: &Graph<'_>) -> Vec<Invariant> {
    let facts: Map<_, _> = graph
        .values()
        .flat_map(|f| f.facts.iter().map(|fact| (fact.id.as_str(), fact)))
        .collect();
    let mut result = vec![];
    let mut entries: Map<&str, Set<String>> = Map::new();
    let mut by_field: Map<String, Vec<(&str, &Access)>> = Map::new();
    for (table, entity) in &arch.matrix {
        let mut updates = vec![];
        let mut paths = vec![];
        let mut represented = Set::new();
        for a in &entity.writes {
            let path = &arch.paths[&a.path];
            if path.steps.is_empty() {
                let Some((_, statement)) = facts[a.fact.as_str()].detail.split_once(' ') else {
                    continue;
                };
                if statement
                    .split_whitespace()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("update"))
                {
                    updates.push(SiteUpdate {
                        access: a,
                        update: sql::update(statement),
                    });
                }
            }
            // An operation opening its own transaction is the local command.
            // Do not count the many upstream paths used to invoke it again.
            let owner = |id: &str| graph[id].facts.iter().any(|f| f.kind == "begin");
            if a.transaction.is_some()
                || (path.steps.is_empty() && owner(&path.entry))
                || (arch.symbols[&path.entry].public
                    && !path
                        .steps
                        .iter()
                        .any(|s| arch.symbols[&s.target].public || owner(&s.target)))
            {
                paths.push(a);
                represented.insert(&a.fact);
            }
        }
        let transactional: Set<_> = entity
            .writes
            .iter()
            .filter(|w| w.transaction.is_some())
            .map(|w| &w.fact)
            .collect();
        paths.retain(|a| {
            a.transaction.is_some()
                || !arch.paths[&a.path].steps.is_empty()
                || !transactional.contains(&a.fact)
        });
        paths.extend(
            entity
                .writes
                .iter()
                .filter(|a| !represented.contains(&a.fact) && arch.paths[&a.path].steps.is_empty()),
        );
        for access in &paths {
            if !arch.paths[&access.path].steps.is_empty() {
                entries
                    .entry(&access.fact)
                    .or_default()
                    .insert(access.path.clone());
            }
        }
        for site in &updates {
            if let Some(u) = &site.update {
                for field in u.fields.keys() {
                    by_field
                        .entry(field.clone())
                        .or_default()
                        .push((table, site.access));
                }
            }
        }
        let sites = updates
            .iter()
            .map(|site| (table.as_str(), site.access))
            .collect::<Vec<_>>();
        row_counts(arch, graph, &sites, &facts, None, &mut result);
        if updates.len() >= 2 {
            sql_rules(arch, table, &updates, &mut result);
        }
        transition_rules(arch, graph, table, &updates, &facts, &mut result);
        let updated: Set<_> = updates.iter().map(|u| &u.access.fact).collect();
        let update_paths: Vec<_> = paths
            .iter()
            .copied()
            .filter(|a| updated.contains(&a.fact))
            .collect();
        guard_rules(arch, graph, table, &update_paths, &facts, &mut result);
        guard_predicates(arch, graph, table, &updates, &facts, &mut result);
        if arch.aggregates.iter().any(|g| g.anchor == *table) {
            for verb in ["update", "insert", "delete", "replace"] {
                let writes: Vec<_> = paths
                    .iter()
                    .copied()
                    .filter(|a| {
                        facts[a.fact.as_str()]
                            .detail
                            .split_whitespace()
                            .nth(1)
                            .is_some_and(|v| v.eq_ignore_ascii_case(verb))
                    })
                    .collect();
                paired_writes(arch, table, &writes, verb, &mut result);
            }
        }
    }
    for (field, sites) in &by_field {
        row_counts(arch, graph, sites, &facts, Some(field), &mut result);
    }
    for rule in &mut result {
        for obs in rule
            .supports
            .iter_mut()
            .chain(&mut rule.exceptions)
            .chain(&mut rule.unknown)
        {
            if arch.paths[&obs.path].steps.is_empty()
                && let Some(routes) = entries.get(obs.fact.as_str())
            {
                obs.entries = routes.clone();
            }
        }
    }
    super::applicability::classify(arch, graph, &facts, &mut result);
    result
}

fn sql_rules(
    arch: &Architecture,
    table: &str,
    updates: &[SiteUpdate<'_>],
    result: &mut Vec<Invariant>,
) {
    let parsed = updates.iter().filter_map(|site| site.update.as_ref());
    let filters: Set<_> = parsed.clone().flat_map(|u| u.filters.iter()).collect();
    for (field, kind) in filters {
        let label = match kind.as_str() {
            "parameter" => "与绑定参数相等",
            "value" => "等于指定值或属于限定集合",
            "is_null" => "为空",
            "not_null" => "非空",
            "upper_bound" => "满足上界条件",
            _ => "满足下界条件",
        };
        let mut rule = Invariant::new(
            arch,
            table,
            "predicate",
            format!("{field}:{kind}"),
            format!("更新 {table} 时，WHERE 要求 {field} {label}"),
        );
        for site in updates {
            match &site.update {
                Some(u) if u.filters.get(field) == Some(kind) => rule
                    .supports
                    .push(Observation::new(site.access, "matching_predicate").with_field(u, field)),
                Some(u) if !u.opaque && !u.ambiguous.contains(field) => {
                    let reason = if u.filters.contains_key(field) {
                        "different_predicate"
                    } else {
                        "missing_predicate"
                    };
                    rule.exceptions
                        .push(Observation::new(site.access, reason).with_field(u, field));
                }
                _ => rule
                    .unknown
                    .push(Observation::new(site.access, "complex_sql")),
            }
        }
        if rule.repeated(arch) {
            result.push(rule)
        }
    }
    let increments: Set<_> = parsed
        .flat_map(|u| {
            u.fields.iter().filter_map(|(name, assignment)| {
                (*assignment == Assignment::Increment).then_some(name)
            })
        })
        .collect();
    for field in increments {
        let mut rule = Invariant::new(
            arch,
            table,
            "increment",
            field.clone(),
            format!("更新 {table} 时，同一 SQL 将 {field} 加一"),
        );
        for site in updates {
            let Some(u) = &site.update else {
                rule.unknown
                    .push(Observation::new(site.access, "complex_sql"));
                continue;
            };
            match u.fields.get(field) {
                Some(Assignment::Increment) => rule
                    .supports
                    .push(Observation::new(site.access, "increment")),
                None => rule
                    .exceptions
                    .push(Observation::new(site.access, "not_updated")),
                Some(Assignment::Other) => rule
                    .unknown
                    .push(Observation::new(site.access, "complex_assignment")),
                _ => rule
                    .exceptions
                    .push(Observation::new(site.access, "different_assignment")),
            }
        }
        if rule.repeated(arch) {
            result.push(rule)
        }
    }
}

fn guard_rules(
    arch: &Architecture,
    graph: &Graph<'_>,
    table: &str,
    paths: &[&Access],
    facts: &Map<&str, &Fact>,
    result: &mut Vec<Invariant>,
) {
    let mut guards = Set::new();
    let mut routes = vec![];
    for a in paths {
        let path = &arch.paths[&a.path];
        let mut checks = vec![];
        let limits = path
            .steps
            .iter()
            .map(|s| (s.line, s.col))
            .chain(std::iter::once(pos(facts[a.fact.as_str()])));
        for (symbol, limit) in path.symbols().zip(limits) {
            for f in graph[symbol]
                .facts
                .iter()
                .filter(|f| f.kind == "guard" && pos(f) < limit)
            {
                if !f.nested {
                    guards.insert(&f.detail);
                }
                checks.push(f);
            }
        }
        routes.push((a, checks));
    }
    for guard in guards {
        let mut rule = Invariant::new(
            arch,
            table,
            "guard",
            guard.clone(),
            format!("更新 {table} 前调用 {guard} 并传播失败"),
        );
        for (a, checks) in &routes {
            let mut observation = Observation::new(a, "preceding_check");
            let mut unconditional = false;
            for f in checks.iter().filter(|f| f.detail == *guard) {
                observation.related.insert(f.id.clone());
                unconditional |= !f.nested;
            }
            for symbol in arch.paths[&a.path].symbols() {
                for f in graph[symbol]
                    .facts
                    .iter()
                    .filter(|f| observation.related.contains(&f.id))
                {
                    if let Some(key) = guard_call(arch, symbol, f) {
                        observation.via.insert(key.clone());
                    }
                }
            }
            if unconditional {
                rule.supports.push(observation)
            } else if !observation.related.is_empty() {
                observation.reason = "conditional_check";
                rule.unknown.push(observation)
            } else {
                observation.reason = "check_not_seen";
                rule.exceptions.push(observation)
            }
        }
        if rule.repeated(arch) {
            result.push(rule)
        }
    }
}

// Only a checked result bound into the specific SET slot can seed a
// transition rule. A nearby call with an unused result is insufficient.
fn transition_rules(
    arch: &Architecture,
    graph: &Graph<'_>,
    table: &str,
    updates: &[SiteUpdate<'_>],
    facts: &Map<&str, &Fact>,
    result: &mut Vec<Invariant>,
) {
    let mut gates = Map::new();
    for site in updates {
        let Some(update) = &site.update else { continue };
        let path = &arch.paths[&site.access.path];
        let func = &graph[&path.entry];
        let at = pos(facts[site.access.fact.as_str()]);
        let Some(sql) = func.flow.sites.iter().find(|s| s.sql_start == Some(at)) else {
            continue;
        };
        for edge in &func.edges {
            let call = &func.flow.sites[edge.site];
            let Some(var) = &call.result else { continue };
            if call.nested || (call.line, call.col) >= at || func.flow.shadowed.contains(var) {
                continue;
            }
            let target = &graph[&edge.target];
            let mappings: Vec<_> = target
                .facts
                .iter()
                .filter(|f| f.kind == "mapping")
                .collect();
            if mappings.len() < 2 || !target.facts.iter().any(|f| f.kind == "reject_other") {
                continue;
            }
            for (field, value) in &update.fields {
                let Assignment::Slot(index) = value else {
                    continue;
                };
                if !sql
                    .sql_args
                    .get(*index)
                    .is_some_and(|names| names.contains(var))
                {
                    continue;
                }
                let witness = arch.paths.iter().find(|(_, p)| {
                    p.entry == path.entry && matches!(p.steps.as_slice(), [step]
                        if step.target == edge.target && (step.line, step.col) == (call.line, call.col))
                });
                if let Some((key, _)) = witness {
                    gates
                        .entry((field, &edge.target))
                        .or_insert_with(Map::new)
                        .insert(&site.access.fact, key);
                }
            }
        }
    }
    for ((field, gate), supported) in gates {
        let name = &arch.symbols[gate].operation;
        let mut rule = Invariant::new(
            arch,
            table,
            "transition",
            format!("{field}:{name}"),
            format!("更新 {table}.{field} 时，写入参数引用 {name} 校验后的结果"),
        );
        for site in updates {
            let Some(update) = &site.update else {
                rule.unknown
                    .push(Observation::new(site.access, "complex_sql"));
                continue;
            };
            let Some(assignment) = update.fields.get(field) else {
                continue;
            };
            if let Some(key) = supported.get(&site.access.fact) {
                let mut obs = Observation::new(site.access, "checked_result_bound");
                obs.via.insert((*key).clone());
                obs.related.extend(
                    graph[gate]
                        .facts
                        .iter()
                        .filter(|f| {
                            matches!(f.kind.as_str(), "mapping" | "reject_other" | "requires")
                        })
                        .map(|f| f.id.clone()),
                );
                rule.supports.push(obs);
            } else if *assignment == Assignment::Literal {
                rule.exceptions.push(
                    Observation::new(site.access, "literal_assignment").with_field(update, field),
                );
            } else {
                rule.unknown
                    .push(Observation::new(site.access, "unresolved_value"));
            }
        }
        // A rejecting state machine is explicit evidence even at one call site.
        result.push(rule);
    }
}

fn paired_writes(
    arch: &Architecture,
    table: &str,
    paths: &[&Access],
    verb: &str,
    result: &mut Vec<Invariant>,
) {
    let peers: Set<_> = arch
        .aggregates
        .iter()
        .filter(|g| g.anchor == table)
        .flat_map(|g| g.entities.iter().filter(|peer| *peer != table))
        .collect();
    for peer in peers {
        let mut rule = Invariant::new(
            arch,
            table,
            "co_write",
            format!("{verb}:{peer}"),
            format!(
                "对 {table} 执行 {} 的事务也写入 {peer}",
                verb.to_ascii_uppercase()
            ),
        );
        let mut seen = Set::new();
        let mut ordered = paths.to_vec();
        ordered.sort_by_key(|a| a.conditional);
        for a in ordered {
            let Some(tx) = &a.transaction else {
                rule.unknown
                    .push(Observation::new(a, "transaction_unresolved"));
                continue;
            };
            if !seen.insert(tx) {
                continue;
            }
            let mut obs = Observation::new(a, "same_transaction");
            obs.related.extend([tx.begin.clone(), tx.commit.clone()]);
            let mut unconditional = false;
            for other in arch.matrix[peer]
                .writes
                .iter()
                .filter(|w| w.transaction.as_ref() == Some(tx))
            {
                obs.via.insert(other.path.clone());
                obs.related.insert(other.fact.clone());
                unconditional |= !other.conditional;
            }
            if unconditional {
                rule.supports.push(obs)
            } else if !obs.via.is_empty() {
                obs.reason = "conditional_companion";
                rule.unknown.push(obs);
            } else {
                obs.reason = "companion_not_seen";
                rule.exceptions.push(obs);
            }
        }
        if rule.repeated(arch) {
            result.push(rule)
        }
    }
}

// An explicit affected-row check can recur across storage shapes. Require
// multiple supporting tables for that weaker, column-based hypothesis.
fn row_counts(
    arch: &Architecture,
    graph: &Graph<'_>,
    sites: &[(&str, &Access)],
    facts: &Map<&str, &Fact>,
    field: Option<&str>,
    result: &mut Vec<Invariant>,
) {
    if sites.len() < 2 {
        return;
    }
    let tables: Set<_> = sites.iter().map(|(name, _)| name.to_string()).collect();
    if field.is_some() && tables.len() < 2 {
        return;
    }
    let scope = tables.iter().cloned().collect::<Vec<_>>().join("、");
    let mut rule = Invariant::new(
        arch,
        &scope,
        "affected_rows",
        field.unwrap_or("*").into(),
        format!(
            "更新 {scope}{}后，检查受影响行数为 1，否则报错",
            field.map(|c| format!(" 的 {c} 字段")).unwrap_or_default()
        ),
    );
    rule.tables = tables;
    let mut supporting_tables = Set::new();
    for (table, a) in sites {
        let func = &graph[&arch.paths[&a.path].entry];
        let check = func
            .flow
            .row_checks
            .iter()
            .find(|c| c.write == pos(facts[a.fact.as_str()]));
        let checked = check.and_then(|check| {
            func.facts.iter().find(|f| {
                if pos(f) != check.check {
                    return false;
                }
                let cond = f.detail.split_whitespace().collect::<String>();
                (f.kind == "reject_if" && cond == format!("{}!=1", check.binding))
                    || (f.kind == "requires" && cond == format!("{}==1", check.binding))
            })
        });
        if let Some(f) = checked {
            let mut obs = Observation::new(a, "exactly_one");
            obs.related.insert(f.id.clone());
            rule.supports.push(obs);
            supporting_tables.insert(table);
        } else if let Some(condition) = check.and_then(|c| c.success_branch.as_ref()) {
            let mut obs = Observation::new(a, "success_branch_only");
            obs.condition = Some(condition.clone());
            rule.exceptions.push(obs);
        } else if func.flow.discarded.contains(&pos(facts[a.fact.as_str()])) {
            rule.exceptions
                .push(Observation::new(a, "row_count_discarded"));
        } else {
            rule.unknown
                .push(Observation::new(a, "row_count_unresolved"));
        }
    }
    if (field.is_none() || supporting_tables.len() >= 2) && rule.repeated(arch) {
        result.push(rule)
    }
}

// Pair a check with an SQL predicate only if they recur together at
// different writers and the same predicate is absent at unguarded sites.
// Conditional checks are a separate cohort, never evidence of a violation.
fn guard_predicates(
    arch: &Architecture,
    graph: &Graph<'_>,
    table: &str,
    updates: &[SiteUpdate<'_>],
    facts: &Map<&str, &Fact>,
    result: &mut Vec<Invariant>,
) {
    let mut sites = vec![];
    let mut guards = Map::new();
    for site in updates {
        let Some(update) = &site.update else { continue };
        let symbol = &arch.paths[&site.access.path].entry;
        let before = pos(facts[site.access.fact.as_str()]);
        let checks: Vec<_> = graph[symbol]
            .facts
            .iter()
            .filter(|f| f.kind == "guard" && pos(f) < before)
            .collect();
        for check in checks.iter().filter(|f| !f.nested) {
            for (field, kind) in &update.filters {
                if kind == "parameter" {
                    guards
                        .entry((&check.detail, field))
                        .or_insert_with(Set::new)
                        .insert(symbol);
                }
            }
        }
        sites.push((site.access, symbol, update, checks));
    }
    for ((guard, field), writers) in guards {
        if writers.len() < 2 {
            continue;
        }
        let mut rule = Invariant::new(
            arch,
            table,
            "guard_predicate",
            format!("{guard}:{field}"),
            format!("更新 {table} 前无条件检查 {guard} 的样本也在 WHERE 中核对 {field} 参数"),
        );
        let mut contrast = false;
        let mut shared = false;
        for (a, symbol, update, checks) in &sites {
            let matching: Vec<_> = checks.iter().filter(|f| f.detail == *guard).collect();
            let has_filter = update.filters.get(field).is_some_and(|k| k == "parameter");
            if matching.is_empty() {
                rule.comparisons.insert(a.path.clone());
                if has_filter {
                    shared = true
                } else if !update.opaque && !update.ambiguous.contains(field) {
                    contrast = true
                }
                continue;
            }
            let mut obs = Observation::new(a, "paired_check");
            for f in &matching {
                obs.related.insert(f.id.clone());
                if let Some(key) = guard_call(arch, symbol, f) {
                    obs.via.insert(key.clone());
                }
            }
            if matching.iter().all(|f| f.nested) {
                obs.reason = if has_filter {
                    "conditional_check"
                } else {
                    "conditional_check_without_predicate"
                };
                rule.unknown.push(obs);
            } else if has_filter {
                rule.supports.push(obs)
            } else if update.opaque || update.ambiguous.contains(field) {
                obs.reason = "complex_sql";
                rule.unknown.push(obs)
            } else {
                obs.reason = "missing_predicate";
                rule.exceptions.push(obs)
            }
        }
        if contrast && !shared && rule.repeated(arch) {
            result.push(rule)
        }
    }
}

fn guard_call<'a>(arch: &'a Architecture, symbol: &str, f: &Fact) -> Option<&'a String> {
    let mut matching = arch.paths.iter().filter(|(_, p)| {
        p.entry == symbol && matches!(p.steps.as_slice(), [step]
            if step.line == f.line && arch.symbols[&step.target].operation.rsplit("::").next() == Some(f.detail.as_str()))
    });
    let (key, _) = matching.next()?;
    matching.next().is_none().then_some(key)
}
