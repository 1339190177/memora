//! Persist and resolve semantic relation edges.
//! CALLS and IMPORTS stay on their existing tables and linker.
use crate::{
    lang::Family,
    resolve::{Lookup, Resolver},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const RELATION_TYPES: [&str; 28] = [
    "CALLS",
    "CONSTRUCTS",
    "ASYNC_CALLS",
    "DATA_FLOWS",
    "HTTP_CALLS",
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
    "HANDLES_ROUTE",
    "HANDLES_GRPC",
    "HANDLES_GRAPHQL",
    "HANDLES_TRPC",
    "EMITS",
    "LISTENS_ON",
    "HANDLES_TOOL",
    "CONFIGURES",
    "RESOURCE_DEPENDS_ON",
    "SIMILAR_TO",
    "FILE_CHANGES_WITH",
    "TESTS",
];

const EXTERNAL_RELATIONS: [&str; 8] = [
    "HTTP_CALLS",
    "EMITS",
    "LISTENS_ON",
    "HANDLES_TOOL",
    "HANDLES_GRPC",
    "HANDLES_GRAPHQL",
    "HANDLES_TRPC",
    "CONFIGURES",
];

const RESOURCE_RELATIONS: [&str; 1] = ["RESOURCE_DEPENDS_ON"];

pub fn external_descriptor(kind: &str, name: &str) -> Option<(String, String, String)> {
    let (external_kind, prefix) = match kind {
        "HTTP_CALLS" => ("http", ""),
        "EMITS" | "LISTENS_ON" => ("channel", "channel:"),
        "HANDLES_TOOL" => ("tool", "tool:"),
        "HANDLES_GRPC" => ("grpc", "grpc:"),
        "HANDLES_GRAPHQL" => ("graphql", "graphql:"),
        "HANDLES_TRPC" => ("trpc", "trpc:"),
        "CONFIGURES" => ("config", "config:"),
        "RESOURCE_DEPENDS_ON" => ("resource", "resource:"),
        _ => return None,
    };
    let value = name.strip_prefix(prefix).unwrap_or(name);
    if value.is_empty() {
        return None;
    }
    Some((
        format!("external:{external_kind}:{value}"),
        external_kind.to_owned(),
        value.to_owned(),
    ))
}

pub fn is_external(kind: &str) -> bool {
    EXTERNAL_RELATIONS.contains(&kind) || RESOURCE_RELATIONS.contains(&kind)
}

pub fn known(relation: &str) -> bool {
    relation.eq_ignore_ascii_case("ALL")
        || RELATION_TYPES
            .iter()
            .any(|kind| kind.eq_ignore_ascii_case(relation))
}

pub fn normalize(relation: &str) -> String {
    relation.to_ascii_uppercase()
}

struct Def {
    id: i64,
    file: i64,
    kind: String,
    name: String,
    qualified: String,
}

struct GoInterface {
    id: i64,
    dir: String,
    name: String,
}

/// Persist relation sites from either graph builder. Awaited calls retain the
/// same type evidence as ordinary calls for the shared call resolver.
pub(crate) fn insert_sites(db: &Connection, id: i64, symbol: &crate::parse::Symbol) -> Result<()> {
    // Relations currently share one row for identical names and receivers on
    // a line. Discard conflicting type evidence from different lexical scopes.
    let mut insert = db.prepare_cached(
        "INSERT INTO code_rel(src,kind,name,receiver,line,inference,inferred_type,returned)
         VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(src,kind,name,receiver,line) DO UPDATE SET
             returned=excluded.returned,inference=excluded.inference,
             inferred_type=CASE WHEN excluded.returned THEN excluded.inferred_type END
         WHERE (excluded.returned AND NOT code_rel.returned)
            OR (excluded.kind IN ('READS_FIELD','WRITES_FIELD','ACCESSES')
                AND code_rel.inferred_type IS NOT excluded.inferred_type)",
    )?;
    for (kind, sites) in crate::parse::relation_sites(symbol) {
        for site in sites {
            insert.execute(params![
                id,
                kind,
                site.name,
                site.receiver,
                site.line as i64,
                site.inference,
                site.inferred_type,
                kind == "ASYNC_CALLS" && site.returned,
            ])?;
        }
    }
    Ok(())
}

fn declared_field(
    definitions: &HashMap<(u8, String), Vec<Def>>,
    family: u8,
    file: i64,
    owner: &str,
    name: &str,
) -> Option<i64> {
    let mut fields = definitions
        .get(&(family, name.to_owned()))?
        .iter()
        .filter(|def| {
            def.file == file
                && def.kind == "field"
                && def.qualified.rsplit_once("::") == Some((owner, name))
        });
    let field = fields.next()?;
    fields.next().is_none().then_some(field.id)
}

fn go_field_target(
    go: &crate::go::Packages,
    definitions: &HashMap<(u8, String), Vec<Def>>,
    file: i64,
    path: &Path,
    owner: &str,
    name: &str,
) -> Option<i64> {
    let (owner, in_scope) = go.field_scope(file, path, owner, name)?;
    let family = Family::Go.id();
    let mut owners = definitions
        .get(&(family, owner.to_owned()))?
        .iter()
        .filter(|def| {
            def.qualified == owner
                && in_scope(def.file)
                && matches!(def.kind.as_str(), "type" | "alias" | "interface")
        });
    let declaration = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    declared_field(definitions, family, declaration.file, owner, name)
}

fn rust_field_target(
    resolver: &Resolver,
    definitions: &HashMap<(u8, String), Vec<Def>>,
    file: i64,
    path: &str,
    ty: &str,
    member: &str,
) -> Option<i64> {
    let (module, name) = ty.rsplit_once("::").unwrap_or(("", ty));
    let (file, name) = match resolver.lookup(file, path, module, name) {
        Lookup::Bound(target) if target.owner.is_empty() => (target.file, target.name),
        Lookup::Unbound if module.is_empty() || module == "self" => (file, name.to_owned()),
        _ => return None,
    };
    let rust = Family::Rust.id();
    // The tracked module and the nominal type must identify a single
    // declaration before the field name is considered.
    let mut owners = definitions
        .get(&(rust, name.clone()))?
        .iter()
        .filter(|def| def.file == file && def.qualified == name && def.kind == "type");
    let owner = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    declared_field(definitions, rust, owner.file, &owner.qualified, member)
}

pub fn link(
    db: &Connection,
    project: &str,
    resolver: &Resolver,
    jvm: &crate::lang::jvm::index::Index<i64>,
    deps: Option<&crate::graph::Dependencies>,
    trusted_derived: bool,
) -> Result<()> {
    let go = resolver.go_packages();
    let mut clock = crate::IndexTimer::start();
    // Stage derived rows in their original insertion order. A blanket
    // delete/reinsert rewrites indexes and WAL pages even for one local edit.
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS code_next_rel(
        src INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL,
        receiver TEXT NOT NULL, line INTEGER NOT NULL, target INTEGER,
        resolution TEXT, confidence REAL, PRIMARY KEY(src,kind,name,receiver,line)
    ) WITHOUT ROWID;
    DELETE FROM temp.code_next_rel;",
    )?;
    let mut definitions: HashMap<(u8, String), Vec<Def>> = HashMap::new();
    let mut go_methods: HashMap<(String, String), HashSet<String>> = HashMap::new();
    let mut go_interfaces: Vec<GoInterface> = Vec::new();
    let mut stmt = db.prepare(
        "SELECT s.id,s.file,s.name,s.qualified,s.kind,f.path,s.signature,s.first_line FROM code_symbol s
         JOIN code_file f ON f.id=s.file WHERE f.project=? ORDER BY s.id",
    )?;
    let mut python = crate::lang::python::Classes::default();
    let mut lexical = crate::lang::qualified::Index::default();
    lexical.load_imports(db, project)?;
    let mut hcl_targets = crate::resources::hcl::Targets::default();
    let mut rows = stmt.query([project])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(5)?;
        let parsed_family = Family::of(Path::new(&path));
        let family = parsed_family.map(Family::id).unwrap_or(0);
        let name: String = row.get(2)?;
        let qualified: String = row.get(3)?;
        let kind: String = row.get(4)?;
        let file: i64 = row.get(1)?;
        let id: i64 = row.get(0)?;
        hcl_targets.add(Path::new(&path), &qualified, id);
        if parsed_family == Some(Family::Python) {
            python.add(file, &kind, &qualified, id, row.get::<_, i64>(7)? as usize);
        }
        if let Some(family) =
            parsed_family.filter(|family| crate::lang::qualified::supports(*family))
        {
            lexical.add(
                crate::lang::qualified::Scope {
                    family,
                    file,
                    path: Path::new(&path),
                },
                &kind,
                &qualified,
                row.get_ref(6)?.as_str_or_null()?.unwrap_or_default(),
                id,
            );
        }
        if family == Family::Go.id()
            && kind == "function"
            && let Some((owner, method)) = qualified.rsplit_once("::")
        {
            go_methods
                .entry((go_dir(&path), owner.to_owned()))
                .or_default()
                .insert(method.to_owned());
        }
        definitions
            .entry((family, name.clone()))
            .or_default()
            .push(Def {
                id,
                file,
                kind: kind.clone(),
                name: name.clone(),
                qualified,
            });
        if family == Family::Go.id() && kind == "interface" {
            go_interfaces.push(GoInterface {
                id,
                dir: go_dir(&path),
                name,
            });
        }
    }
    drop(rows);
    clock.lap("relations.definitions", 0);

    let mut edge_query = String::from(
        "SELECT r.rowid,s.file,s.qualified,f.path,r.kind,r.name,r.receiver,r.inferred_type,r.inference,
                r.target,r.resolution,r.confidence,r.line
         FROM code_rel r
         JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND r.kind NOT IN ('ASYNC_CALLS','DATA_FLOWS','OVERRIDES','SIMILAR_TO')
           AND NOT (r.kind='TESTS' AND r.receiver='call')
           AND NOT (r.kind='IMPLEMENTS' AND r.receiver='implicit')",
    );
    let mut args = vec![project.to_owned()];
    if let Some(deps) = deps {
        deps.filter(&mut edge_query, &mut args, true)?;
    }
    let mut edges = db.prepare(&edge_query)?;
    let mut updates = Vec::new();
    let mut scanned = 0;
    let mut rows = edges.query(rusqlite::params_from_iter(args))?;
    while let Some(row) = rows.next()? {
        scanned += 1;
        // Preserve resolution semantics but avoid rewriting every secondary
        // index and WAL page for edges that still have the same evidence.
        let mut record =
            |target: Option<i64>, resolution: &'static str, confidence: f64| -> Result<()> {
                if row.get::<_, Option<i64>>(9)? != target
                    || row.get_ref(10)?.as_str_or_null()? != Some(resolution)
                    || row.get::<_, Option<f64>>(11)? != Some(confidence)
                {
                    updates.push((row.get::<_, i64>(0)?, target, resolution, confidence));
                }
                Ok(())
            };
        let file: i64 = row.get(1)?;
        let caller: String = row.get(2)?;
        let path: String = row.get(3)?;
        let kind: String = row.get(4)?;
        let name: String = row.get(5)?;
        let receiver: String = row.get(6)?;
        if kind == "RESOURCE_DEPENDS_ON" {
            let target = if receiver == crate::resources::hcl::RECEIVER {
                hcl_targets
                    .resolve(Path::new(&path), &name)
                    .map(|target| (target, 0.95))
            } else {
                resource_target(&definitions, file, &name)
            };
            if let Some((target, confidence)) = target {
                record(Some(target), "resource_resolved", confidence)?;
                continue;
            }
        }
        if is_external(&kind) {
            record(None, "pattern", 0.7)?;
            continue;
        }
        let parsed_family = Family::of(Path::new(&path));
        let family = parsed_family.map(Family::id).unwrap_or(0);
        if let Some(language) =
            parsed_family.filter(|family| crate::lang::jvm::index::supports(*family))
            && matches!(
                kind.as_str(),
                "CONSTRUCTS" | "READS_FIELD" | "WRITES_FIELD" | "ACCESSES"
            )
        {
            let scope = crate::lang::jvm::index::Scope {
                file,
                caller: &caller,
            };
            let target = if kind == "CONSTRUCTS" {
                jvm.constructor(scope, &name, language == Family::Kotlin)
            } else {
                let inferred_type = row.get_ref(7)?.as_str_or_null()?;
                let inference = row.get_ref(8)?.as_str_or_null()?;
                let receiver = inferred_type.or_else(|| (receiver == "this").then_some("this"));
                receiver.and_then(|receiver| jvm.member(scope, receiver, &name, true, inference))
            };
            let (resolution, confidence) = if target.is_some() {
                ("qualified_name", 0.95)
            } else {
                ("unresolved", 0.0)
            };
            record(target, resolution, confidence)?;
            continue;
        }
        if parsed_family == Some(Family::Rust)
            && matches!(kind.as_str(), "READS_FIELD" | "WRITES_FIELD" | "ACCESSES")
        {
            let target = row
                .get_ref(7)?
                .as_str_or_null()?
                .and_then(|ty| rust_field_target(resolver, &definitions, file, &path, ty, &name));
            let (resolution, confidence) = if target.is_some() {
                ("receiver_type", 0.95)
            } else {
                ("unresolved", 0.0)
            };
            record(target, resolution, confidence)?;
            continue;
        }
        if parsed_family.is_some_and(crate::lang::script_fields::supports)
            && matches!(kind.as_str(), "READS_FIELD" | "WRITES_FIELD" | "ACCESSES")
        {
            let target = if row.get_ref(8)?.as_str_or_null()?
                == Some(crate::lang::script_fields::LOCAL_OWNER)
            {
                row.get_ref(7)?
                    .as_str_or_null()?
                    .and_then(|owner| declared_field(&definitions, family, file, owner, &name))
            } else {
                None
            };
            let (resolution, confidence) = if target.is_some() {
                ("qualified_name", 0.95)
            } else {
                ("unresolved", 0.0)
            };
            record(target, resolution, confidence)?;
            continue;
        }
        if parsed_family == Some(Family::Python) && kind == "CONSTRUCTS" {
            let scope = crate::lang::python::Scope {
                file,
                caller: &caller,
                line: row.get::<_, i64>(12)? as usize,
            };
            let resolved = python.constructor(scope, &receiver, &name, |local| {
                resolver.import_slot(file, local)
            });
            match resolved {
                Some((target, true)) => record(Some(target), "explicit_import", 1.0)?,
                Some((target, false)) => record(Some(target), "local_scope", 0.95)?,
                None => record(None, "unresolved", 0.0)?,
            }
            continue;
        }
        if parsed_family == Some(Family::Go)
            && matches!(kind.as_str(), "READS_FIELD" | "WRITES_FIELD" | "ACCESSES")
        {
            let target = row.get_ref(7)?.as_str_or_null()?.and_then(|owner| {
                go_field_target(go, &definitions, file, Path::new(&path), owner, &name)
            });
            let (resolution, confidence) = if target.is_some() {
                ("go_field", 0.95)
            } else {
                ("unresolved", 0.0)
            };
            record(target, resolution, confidence)?;
            continue;
        }
        if let Some(family) =
            parsed_family.filter(|family| crate::lang::qualified::supports(*family))
            && matches!(
                kind.as_str(),
                "CONSTRUCTS" | "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE"
            )
        {
            let target = lexical.resolve(
                crate::lang::qualified::Scope {
                    family,
                    file,
                    path: Path::new(&path),
                },
                &caller,
                &receiver,
                &name,
                true,
            );
            let (resolution, confidence) = if target.is_some() {
                ("qualified_name", 0.95)
            } else {
                ("unresolved", 0.0)
            };
            record(target, resolution, confidence)?;
            continue;
        }
        let target_name = if matches!(kind.as_str(), "READS_FIELD" | "WRITES_FIELD" | "ACCESSES")
            && !receiver.is_empty()
            && receiver != "*"
        {
            if matches!(receiver.as_str(), "self" | "this" | "Self") {
                caller
                    .rsplit_once("::")
                    .map(|(o, _)| o.rsplit("::").next().unwrap_or(o).to_owned())
                    .unwrap_or(name.clone())
            } else {
                receiver.clone()
            }
        } else {
            name.clone()
        };
        let candidates = definitions.get(&(family, target_name));
        let mut best = None;
        let mut best_score = 0;
        let mut tied = false;
        for def in candidates.into_iter().flatten() {
            let prefer_type = matches!(
                kind.as_str(),
                "USES_TYPE"
                    | "PARAM_TYPE"
                    | "RETURNS_TYPE"
                    | "IMPLEMENTS"
                    | "EXTENDS"
                    | "INHERITS"
                    | "READS_FIELD"
                    | "WRITES_FIELD"
                    | "ACCESSES"
                    | "CONSTRUCTS"
            );
            if prefer_type && !matches!(def.kind.as_str(), "type" | "interface" | "enum" | "alias")
            {
                continue;
            }
            let score = if def.file == file { 2 } else { 1 };
            if best.is_none() || score > best_score {
                best = Some(def.id);
                best_score = score;
                tied = false;
            } else if score == best_score {
                tied = true;
            }
        }
        let target = if tied { None } else { best };
        let (resolution, confidence) = if target.is_some() {
            ("resolved", 0.9)
        } else {
            ("unresolved", 0.0)
        };
        record(target, resolution, confidence)?;
    }
    drop(rows);
    clock.record("relations.scan", "-", scanned, 0);
    let updated = updates.len();
    write_resolutions(db, updates)?;
    clock.lap("relations.write", updated);

    let local = deps.filter(|_| trusted_derived);
    if let Some(delta) = local {
        db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS code_derived_callers(id INTEGER PRIMARY KEY); DELETE FROM temp.code_derived_callers;")?;
        db.execute("INSERT OR IGNORE INTO temp.code_derived_callers SELECT value FROM json_each(?1) UNION SELECT caller FROM code_call WHERE rowid IN (SELECT value FROM json_each(?2)) UNION SELECT src FROM code_rel WHERE rowid IN (SELECT value FROM json_each(?3))",params![serde_json::to_string(&delta.replaced)?,serde_json::to_string(&delta.calls)?,serde_json::to_string(&delta.relations)?])?;
    }
    let mut tests = String::from("INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence)
         SELECT c.caller,'TESTS',t.name,'call',c.line,c.target,'call',COALESCE(c.confidence,0.8)
         FROM code_call c
         JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file
         JOIN code_symbol t ON t.id=c.target
         WHERE f.project=?1 AND s.is_test=1 AND c.target IS NOT NULL");
    if local.is_some() {
        tests.push_str(" AND c.caller IN (SELECT id FROM temp.code_derived_callers)");
    }
    tests.push_str(" ORDER BY c.caller,c.name,c.receiver,c.line,c.col");
    db.execute(&tests, [project])?;

    if local.is_none_or(|delta| delta.hierarchy_changed) {
        db.execute(
        "DELETE FROM code_rel WHERE kind='IMPLEMENTS' AND receiver='implicit'
         AND src IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?)",
        [project],
    )?;
        // Only nonempty method sets can implement a nonempty interface.
        // Read candidate types once and borrow their method sets across interfaces.
        let mut types = db.prepare(
            "SELECT s.id,f.path,s.name FROM code_symbol s
            JOIN code_file f ON f.id=s.file
            WHERE f.project=? AND s.kind='type' AND f.path LIKE '%.go'",
        )?;
        let mut candidates = Vec::new();
        let mut rows = types.query([project])?;
        while let Some(row) = rows.next()? {
            let key = (go_dir(row.get_ref(1)?.as_str()?), row.get(2)?);
            if let Some(owned) = go_methods.get(&key) {
                candidates.push((row.get::<_, i64>(0)?, owned));
            }
        }
        for iface in &go_interfaces {
            let Some(iface_methods) = go_methods.get(&(iface.dir.clone(), iface.name.clone()))
            else {
                continue;
            };
            if iface_methods.is_empty() {
                continue;
            }
            for &(type_id, owned) in &candidates {
                if type_id == iface.id {
                    continue;
                }
                if iface_methods.iter().all(|m| owned.contains(m)) {
                    db.execute(
                    "INSERT OR IGNORE INTO code_rel(src,kind,name,receiver,line,target,resolution,confidence)
                     VALUES(?,'IMPLEMENTS',?,'implicit',1,?,'implicit_interface',0.75)",
                    params![type_id, iface.name, iface.id],
                )?;
                }
            }
        }
        derive_overrides(db, project)?;
    } else {
        clock.record("relations.hierarchy", "reused", 0, 0);
    }
    clock.lap("relations.derived", 0);
    if local.is_none_or(|delta| delta.clones_changed) {
        derive_similar(db, project)?;
    } else {
        clock.record("relations.clone_inputs", "reused", 0, 0);
    }
    clock.lap("relations.similar", 0);
    // The call linker has already applied receiver, scope and import evidence.
    // A return flows from the resolved callee into the caller's return value.
    let mut calls=String::from("INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence)
         SELECT c.target,'DATA_FLOWS',s.name,'return:' || c.caller || ':' || c.col,
                c.line,c.caller,'return_flow',c.confidence
         FROM code_call c JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND c.returned=1 AND c.target IS NOT NULL");
    if local.is_some() {
        calls.push_str(" AND c.caller IN (SELECT id FROM temp.code_derived_callers)");
    }
    calls.push_str(" ORDER BY c.caller,c.name,c.receiver,c.line,c.col");
    db.execute(&calls, [project])?;
    let mut awaited = String::from(
        "INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence)
         SELECT r.target,'DATA_FLOWS',s.name,'await:' || r.src,
                r.line,r.src,'return_flow',r.confidence
         FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND r.kind='ASYNC_CALLS' AND r.returned=1 AND r.target IS NOT NULL",
    );
    if local.is_some() {
        awaited.push_str(" AND r.src IN (SELECT id FROM temp.code_derived_callers)");
    }
    awaited.push_str(" ORDER BY r.src,r.name,r.receiver,r.line");
    db.execute(&awaited, [project])?;
    // Only replace generated edges owned by this project. For a certified
    // local update, test and return-flow edges are staged for affected callers
    // (including every competing call on the same line). Incoming derived
    // rowids captured before FK nulling still identify obsolete return flows.
    let mut query = String::from("DELETE FROM code_rel AS r WHERE (");
    let mut args = vec![project.to_owned()];
    if local.is_none_or(|delta| delta.clones_changed) {
        query.push_str("r.kind='SIMILAR_TO' OR ");
    }
    query.push_str("((r.kind='TESTS' AND r.receiver='call') OR (r.kind='DATA_FLOWS' AND r.resolution='return_flow'))");
    if let Some(delta) = local {
        query.push_str(" AND ((r.kind='TESTS' AND r.src IN (SELECT id FROM temp.code_derived_callers)) OR (r.kind='DATA_FLOWS' AND r.target IN (SELECT id FROM temp.code_derived_callers)) OR r.rowid IN (SELECT value FROM json_each(?2)))");
        args.push(serde_json::to_string(&delta.relations)?);
    }
    query.push_str(") AND r.src IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?1)
         AND NOT EXISTS(SELECT 1 FROM temp.code_next_rel n
             WHERE (n.src,n.kind,n.name,n.receiver,n.line)=(r.src,r.kind,r.name,r.receiver,r.line)
             AND n.target IS r.target AND n.resolution IS r.resolution AND n.confidence IS r.confidence)");
    let removed = db.execute(&query, rusqlite::params_from_iter(args))?;
    if local.is_some() {
        clock.record(
            "relations.derived_scope",
            "affected_callers",
            db.query_row("SELECT count(*) FROM temp.code_derived_callers", [], |r| {
                r.get::<_, i64>(0)
            })? as usize,
            0,
        );
    }
    let added = db.execute(
        "INSERT OR IGNORE INTO code_rel(src,kind,name,receiver,line,target,resolution,confidence)
         SELECT src,kind,name,receiver,line,target,resolution,confidence FROM temp.code_next_rel",
        [],
    )?;
    db.execute_batch("DELETE FROM temp.code_next_rel;")?;
    clock.lap("relations.reconcile", added + removed);
    Ok(())
}

type ResolutionUpdate = (i64, Option<i64>, &'static str, f64);

fn write_resolutions(db: &Connection, updates: Vec<ResolutionUpdate>) -> Result<()> {
    const BATCH_THRESHOLD: usize = 1024;
    if updates.is_empty() {
        return Ok(());
    }
    if updates.len() < BATCH_THRESHOLD {
        let mut write =
            db.prepare("UPDATE code_rel SET target=?,resolution=?,confidence=? WHERE rowid=?")?;
        for (id, target, resolution, confidence) in updates {
            write.execute(params![target, resolution, confidence, id])?;
        }
        return Ok(());
    }

    // A single SQLite UPDATE applies large batches in rowid order, reusing
    // its table and index cursors throughout the statement.
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS code_rel_update(
            id INTEGER PRIMARY KEY, target INTEGER, resolution TEXT, confidence REAL
         );
         DELETE FROM temp.code_rel_update;",
    )?;
    let mut stage = db.prepare(
        "INSERT INTO temp.code_rel_update(id,target,resolution,confidence) VALUES(?,?,?,?)",
    )?;
    for (id, target, resolution, confidence) in updates {
        stage.execute(params![id, target, resolution, confidence])?;
    }
    db.execute_batch(
        "UPDATE code_rel SET target=u.target,resolution=u.resolution,confidence=u.confidence
         FROM temp.code_rel_update u WHERE code_rel.rowid=u.id;
         DELETE FROM temp.code_rel_update;",
    )?;
    Ok(())
}

fn resource_target(
    definitions: &HashMap<(u8, String), Vec<Def>>,
    source_file: i64,
    reference: &str,
) -> Option<(i64, f64)> {
    let mut candidates = definitions
        .values()
        .flatten()
        .filter(|definition| matches!(definition.kind.as_str(), "resource" | "config"))
        .filter(|definition| {
            definition.name == reference
                || definition.qualified == reference
                || definition.qualified.ends_with(&format!(".{reference}"))
                || definition.qualified.ends_with(&format!("/{reference}"))
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|definition| (definition.file != source_file, definition.id));
    let first = candidates.first()?;
    let same_score = candidates
        .iter()
        .take_while(|candidate| candidate.file == first.file)
        .count();
    if same_score > 1 {
        return None;
    }
    Some((
        first.id,
        if first.file == source_file {
            0.95
        } else {
            0.85
        },
    ))
}

fn derive_similar(db: &Connection, project: &str) -> Result<()> {
    derive_exact_clones(db, project)?;
    derive_near_clones(db, project)
}

fn derive_exact_clones(db: &Connection, project: &str) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT s.id,s.name,s.kind,s.body_hash
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND length(s.body_hash) >= 16
           AND s.kind IN ('function','type','class','interface','enum','macro')
         ORDER BY s.body_hash,s.stable_id",
    )?;
    let rows = stmt
        .query_map([project], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut insert = db.prepare(
        "INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence)
         VALUES(?,'SIMILAR_TO',?,'body_hash',0,?,'body_hash',0.95)",
    )?;
    let mut start = 0;
    while start < rows.len() {
        let hash = &rows[start].3;
        let mut end = start + 1;
        while end < rows.len() && rows[end].3 == *hash {
            end += 1;
        }
        // Avoid a quadratic explosion from generated or boilerplate-heavy
        // repositories while retaining the first stable 32 candidates.
        let group = &rows[start..end.min(start + 32)];
        for (index, source) in group.iter().enumerate() {
            for target in group.iter().skip(index + 1) {
                if source.0 == target.0 || source.2 != target.2 {
                    continue;
                }
                insert.execute(params![source.0, target.1, target.0])?;
                insert.execute(params![target.0, source.1, source.0])?;
            }
        }
        start = end;
    }
    Ok(())
}

fn derive_near_clones(db: &Connection, project: &str) -> Result<()> {
    struct Candidate {
        id: i64,
        name: String,
        stable_id: String,
        body_hash: String,
    }
    let mut stmt = db.prepare(
        "SELECT s.id,s.name,s.stable_id,s.body_hash,s.similarity_sketch
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND s.similarity_sketch IS NOT NULL
         ORDER BY s.stable_id",
    )?;
    let mut rows = stmt.query([project])?;
    let mut candidates = Vec::new();
    let mut sketches = Vec::new();
    while let Some(row) = rows.next()? {
        let Some(sketch) = crate::similarity::Sketch::decode(row.get_ref(4)?.as_blob()?) else {
            continue;
        };
        candidates.push(Candidate {
            id: row.get(0)?,
            name: row.get(1)?,
            stable_id: row.get(2)?,
            body_hash: row.get(3)?,
        });
        sketches.push(sketch);
    }
    let mut insert = db.prepare(
        "INSERT OR IGNORE INTO temp.code_next_rel(src,kind,name,receiver,line,target,resolution,confidence)
         VALUES(?,'SIMILAR_TO',?,?,0,?,'body_similarity',?)",
    )?;
    for (left, right, score) in crate::similarity::pairs(&sketches) {
        let left = &candidates[left];
        let right = &candidates[right];
        if left.body_hash == right.body_hash {
            continue;
        }
        for (source, target) in [(left, right), (right, left)] {
            insert.execute(params![
                source.id,
                target.name,
                target.stable_id,
                target.id,
                score
            ])?;
        }
    }
    Ok(())
}

fn derive_overrides(db: &Connection, project: &str) -> Result<()> {
    db.execute(
        "DELETE FROM code_rel WHERE kind='OVERRIDES'
         AND src IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?)",
        [project],
    )?;
    let mut symbols = db.prepare(
        "SELECT s.id,s.name,s.qualified,s.kind FROM code_symbol s
         JOIN code_file f ON f.id=s.file WHERE f.project=? ORDER BY s.id",
    )?;
    let rows = symbols
        .query_map([project], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Preserve last-definition-wins for duplicate qualified names.
    let mut by_qualified = HashMap::new();
    let mut owners = HashMap::new();
    let mut methods = HashMap::<&str, HashMap<&str, i64>>::new();
    for (id, _name, qualified, kind) in &rows {
        by_qualified.insert(qualified.as_str(), *id);
        owners.insert(*id, qualified.as_str());
        if kind == "function"
            && let Some((owner, name)) = qualified.rsplit_once("::")
        {
            methods.entry(owner).or_default().insert(name, *id);
        }
    }
    let mut inherited = db.prepare(
        "SELECT r.src,t.qualified,t.name,t.kind FROM code_rel r
         JOIN code_symbol t ON t.id=r.target
         JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND r.kind IN ('IMPLEMENTS','EXTENDS','INHERITS') AND r.target IS NOT NULL
         ORDER BY r.src, CASE WHEN r.kind='IMPLEMENTS' AND r.receiver='implicit' THEN 3
             WHEN r.kind='IMPLEMENTS' THEN 0 WHEN r.kind='EXTENDS' THEN 1 ELSE 2 END,
             r.name,r.receiver,r.line",
    )?;
    let mut rows_inherited = inherited.query([project])?;
    let mut parents = Vec::new();
    while let Some(row) = rows_inherited.next()? {
        parents.push((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ));
    }
    let mut insert = db.prepare(
        "INSERT OR IGNORE INTO code_rel(src,kind,name,receiver,line,target,resolution,confidence)
         VALUES(?,'OVERRIDES',?,'derived',1,?,'derived',0.85)",
    )?;
    for (owner_id, parent_qualified, _, _) in parents {
        let Some(group) = owners.get(&owner_id).and_then(|owner| methods.get(owner)) else {
            continue;
        };
        for (method_name, method_id) in group {
            let parent_method = format!("{parent_qualified}::{method_name}");
            let Some(target) = by_qualified.get(parent_method.as_str()) else {
                continue;
            };
            insert.execute(params![method_id, method_name, target])?;
        }
    }
    Ok(())
}

fn go_dir(path: &str) -> String {
    Path::new(path)
        .parent()
        .unwrap_or(Path::new(""))
        .to_string_lossy()
        .into_owned()
}
