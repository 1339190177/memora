use super::*;

// Prefer an entity that initiates writes across multiple commands.
// Break ties by lexical order, descending into each helper at its call site.
fn order(out: &Architecture, a: &Access, facts: &Map<&str, Position>) -> Vec<Position> {
    out.paths[&a.path]
        .steps
        .iter()
        .map(|s| (s.line, s.col))
        .chain(std::iter::once(facts[a.fact.as_str()]))
        .collect()
}

pub(super) fn infer(out: &mut Architecture, ops: &[Operation]) {
    let facts: Map<_, _> = ops
        .iter()
        .flat_map(|op| op.facts.iter().map(|f| (f.id.as_str(), pos(f))))
        .collect();
    let policies: Set<_> = ops
        .iter()
        .flat_map(|op| {
            op.candidates
                .iter()
                .filter(|c| c.pattern == "mapping")
                .flat_map(|c| c.fact_ids.iter().map(String::as_str))
        })
        .collect();
    let mut transactions = Map::new();
    let mut direct = Map::new();
    for (table, e) in &out.matrix {
        for a in &e.writes {
            let path = &out.paths[&a.path];
            if let Some(tx) = &a.transaction {
                transactions
                    .entry((&path.entry, tx))
                    .or_insert_with(Vec::new)
                    .push((table, a));
            } else if path.steps.is_empty() {
                direct
                    .entry(&path.entry)
                    .or_insert_with(Vec::new)
                    .push((table, a));
            }
        }
    }
    // Count distinct commands, not raw writes. A shared secondary
    // sink should not win merely because it occurs on every path.
    let mut starts = Map::new();
    for ((cmd, _), writes) in &mut transactions {
        writes.sort_by_key(|(_, a)| order(out, a, &facts));
        if let Some((table, _)) = writes.iter().find(|(_, a)| !a.conditional) {
            starts.entry(*table).or_insert_with(Set::new).insert(*cmd);
        }
    }
    let mut aggregates = Map::new();
    let mut owners = Map::new();
    for ((cmd, _), mut writes) in transactions {
        let Some(&(root, _)) = writes
            .iter()
            .filter(|(_, a)| !a.conditional)
            .min_by_key(|(table, _)| std::cmp::Reverse(starts.get(table).map_or(0, Set::len)))
        else {
            record(&mut owners, cmd, writes[0].0, &writes);
            continue;
        };
        record(&mut owners, cmd, root, &writes);
        // Conditional accesses stay visible in the matrix, never combine
        // alternate arms as if they must mutate together.
        writes.retain(|(_, a)| !a.conditional);
        if writes.iter().any(|(name, _)| *name != root) {
            let group = aggregates.entry(root).or_insert_with(|| Boundary {
                anchor: root.clone(),
                ..Default::default()
            });
            let tables = writes.iter().map(|(t, _)| (*t).clone()).collect::<Set<_>>();
            if group.commands.is_empty() {
                group.common_writes = tables;
            } else {
                group.common_writes.retain(|t| tables.contains(t));
            }
            record_group(group, cmd, &writes);
        }
    }
    for (cmd, mut writes) in direct {
        writes.sort_by_key(|(_, a)| order(out, a, &facts));
        let root = writes
            .iter()
            .find(|(_, a)| !a.conditional)
            .unwrap_or(&writes[0])
            .0;
        record(&mut owners, cmd, root, &writes);
    }
    for mut group in aggregates.into_values() {
        enrich(out, &mut group, &policies);
        out.aggregates.push(group);
    }
    // Bipartite components of command owners and PRIMARY write targets.
    // A secondary table (e.g. a shared outbox) cannot join two components.
    let mut links: Map<String, Set<String>> = Map::new();
    for (cmd, (_, roots)) in &owners {
        let owner = out.symbols[*cmd]
            .operation
            .rsplit_once("::")
            .map(|(ty, _)| format!("type:{ty}"))
            .unwrap_or_else(|| format!("fn:{cmd}"));
        for root in roots {
            let key = format!("table:{root}");
            links.entry(owner.clone()).or_default().insert(key.clone());
            links.entry(key).or_default().insert(owner.clone());
        }
    }
    let mut groups = Map::new();
    while let Some((start, _)) = links.first_key_value() {
        let mut stack = vec![start.clone()];
        let mut roots = Set::new();
        while let Some(key) = stack.pop() {
            if let Some(next) = links.remove(&key) {
                stack.extend(next);
                if let Some(name) = key.strip_prefix("table:") {
                    roots.insert(name.to_string());
                }
            }
        }
        let label = roots.first().unwrap().clone();
        for name in roots {
            groups.insert(name, label.clone());
        }
    }
    let mut contexts = Map::new();
    for (cmd, (writes, roots)) in owners {
        let id = &groups[roots.first().unwrap().as_str()];
        let group = contexts.entry(id).or_insert_with(Boundary::default);
        record_group(group, cmd, &writes);
    }
    for mut group in contexts.into_values() {
        if group.commands.len() < 2 {
            continue;
        }
        let mut counts = Map::new();
        for cmd in &group.commands {
            if let Some((ty, _)) = out.symbols[cmd].operation.rsplit_once("::") {
                *counts.entry(ty).or_insert(0usize) += 1;
            }
        }
        group.anchor = counts
            .into_iter()
            .max_by_key(|(_, n)| *n)
            .map(|(ty, _)| ty.to_string())
            .unwrap_or_else(|| group.entities.first().unwrap().clone());
        enrich(out, &mut group, &policies);
        out.contexts.push(group);
    }
}
type Writes<'a> = Vec<(&'a String, &'a Access)>;
type Owners<'a> = Map<&'a String, (Writes<'a>, Set<&'a String>)>;
fn record<'a>(owners: &mut Owners<'a>, cmd: &'a String, root: &'a String, writes: &Writes<'a>) {
    let (all, roots) = owners.entry(cmd).or_default();
    roots.insert(root);
    all.extend(writes);
}
fn record_group(group: &mut Boundary, cmd: &str, writes: &Writes<'_>) {
    group.commands.insert(cmd.into());
    for (table, a) in writes {
        group.entities.insert((*table).clone());
        group.witnesses.insert(a.path.clone());
        group
            .mutations
            .entry(cmd.into())
            .or_default()
            .entry((*table).clone())
            .or_default()
            .push((*a).clone());
    }
}
fn enrich(out: &Architecture, group: &mut Boundary, policies: &Set<&str>) {
    let helpers: Set<_> = group
        .witnesses
        .iter()
        .map(|p| out.paths[p].target().to_owned())
        .collect();
    for (key, path) in &out.paths {
        if group.commands.contains(&path.entry)
            && !path.steps.is_empty()
            && path.facts.iter().any(|id| policies.contains(id.as_str()))
        {
            group.witnesses.insert(key.clone());
        }
    }
    for (name, entity) in &out.matrix {
        if group.entities.contains(name) {
            for a in &entity.writes {
                let path = &out.paths[&a.path];
                if (path.steps.is_empty() && !helpers.contains(path.entry.as_str()))
                    || (out.symbols[&path.entry].public
                        && !group.commands.contains(&path.entry)
                        && helpers.contains(path.target()))
                {
                    group.counterexamples.insert(a.path.clone());
                    group
                        .other_writers
                        .entry(name.clone())
                        .or_default()
                        .insert(path.entry.clone());
                }
            }
        } else {
            for a in &entity.reads {
                if group.commands.contains(&out.paths[&a.path].entry) {
                    group.external_reads.insert(name.clone());
                    group.witnesses.insert(a.path.clone());
                }
            }
        }
    }
}
