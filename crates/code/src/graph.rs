//! Resolve direct calls within one project. Preserve ambiguous sites without
//! traversing them. Re-link unchanged callers when definitions change.
use crate::lang::{Family, qualified, shell};
use crate::resolve::{Lookup, Resolver};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub(crate) const CONSTRUCTOR_CANDIDATE: &str = "constructor_candidate";

#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub name: String,
    pub receiver: String,
    pub line: usize,
    /// Start column of the call site. Distinguishes two calls on one line.
    #[serde(default)]
    pub col: usize,
    /// Parser label such as `constructor` or `field_type`. Owned so blob caches
    /// can round-trip it.
    #[serde(default)]
    pub inference: Option<String>,
    /// Inferred receiver type. The `receiver` field keeps the original site
    /// text so two same-type variables on one line stay distinct.
    #[serde(default)]
    pub inferred_type: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub returned: bool,
}

struct Definition {
    id: i64,
    file: i64,
    owner: String,
    module: String,
    qualified: String,
    root: std::path::PathBuf,
}
fn language(path: &str) -> u8 {
    crate::lang::Family::of(Path::new(path))
        .map(crate::lang::Family::id)
        .unwrap_or(3)
}
fn owner(name: &str) -> &str {
    let scope = name
        .rsplit_once("::")
        .map_or("", |(scope, _)| scope.split('<').next().unwrap_or_default());
    type_name(scope)
}
fn type_name(raw: &str) -> &str {
    raw.split('<')
        .next()
        .unwrap_or(raw)
        .rsplit("::")
        .next()
        .unwrap_or(raw)
        .trim()
}
fn common_method(name: &str) -> bool {
    matches!(
        name,
        "new"
            | "default"
            | "clone"
            | "len"
            | "get"
            | "from"
            | "into"
            | "iter"
            | "as_str"
            | "as_ref"
            | "as_mut"
            | "to_string"
            | "to_owned"
            | "unwrap"
            | "expect"
            | "ok"
            | "err"
            | "map"
            | "and_then"
            | "is_empty"
            | "push"
            | "insert"
            | "contains"
            | "collect"
            | "next"
            | "fmt"
            | "drop"
            | "eq"
            | "cmp"
            | "hash"
            | "borrow"
            | "deref"
            | "index"
            | "add"
            | "sub"
            | "is_some"
            | "is_none"
            | "is_ok"
            | "is_err"
            | "unwrap_or"
    )
}
fn typed_receiver(receiver: &str, inference: Option<&str>) -> bool {
    inference.is_some()
        || matches!(receiver, "self" | "Self" | "this")
        || receiver
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c == '_')
}

/// Restrict small edits to their new callers and possible incoming edges.
/// A path or import change can alter module resolution anywhere, so in
/// those cases discard the filter and link the entire project.
pub(crate) struct Changes {
    names: HashSet<String>,
    paths: Vec<String>,
    dependencies: Option<Dependencies>,
    trusted_derived: bool,
}

impl Default for Changes {
    fn default() -> Self {
        Self {
            names: HashSet::new(),
            paths: Vec::new(),
            dependencies: Some(Dependencies::default()),
            trusted_derived: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct Dependencies {
    pub(crate) replaced: Vec<i64>,
    pub(crate) calls: Vec<i64>,
    pub(crate) relations: Vec<i64>,
    pub(crate) hierarchy_changed: bool,
    pub(crate) clones_changed: bool,
    pub(crate) clone_before: HashMap<i64, CloneBefore>,
    pub(crate) lsh_candidates: Option<usize>,
}

/// The clone inputs for a symbol before its stable numeric ID is rebound.
pub(crate) struct CloneBefore {
    pub(crate) stable_id: String,
    pub(crate) body_hash: String,
    pub(crate) sketch: Option<crate::similarity::Sketch>,
}

impl Dependencies {
    pub(crate) fn filter(
        &self,
        query: &mut String,
        args: &mut Vec<String>,
        relations: bool,
    ) -> Result<()> {
        let id_arg = args.len() + 1;
        let incoming_arg = id_arg + 1;
        let (alias, table, source, incoming) = if relations {
            ("r", "code_rel", "src", &self.relations)
        } else {
            ("c", "code_call", "caller", &self.calls)
        };
        query.push_str(&format!(
            " AND {alias}.rowid IN (
                SELECT rowid FROM {table} WHERE {source} IN (SELECT value FROM json_each(?{id_arg}))
                UNION ALL SELECT value FROM json_each(?{incoming_arg})
             )"
        ));
        args.push(serde_json::to_string(&self.replaced)?);
        args.push(serde_json::to_string(incoming)?);
        Ok(())
    }
}

impl Changes {
    pub(crate) fn trust_derived(&mut self, trusted: bool, lsh_candidates: Option<usize>) {
        self.trusted_derived = trusted;
        if let Some(deps) = &mut self.dependencies {
            deps.lsh_candidates = lsh_candidates;
        }
    }
    pub(crate) fn capture_dependencies(
        &mut self,
        db: &Connection,
        plan: Option<&crate::refresh::Plan>,
    ) -> Result<()> {
        let Some(deps) = &mut self.dependencies else {
            return Ok(());
        };
        let Some(plan) = plan.filter(|plan| plan.declarations_unchanged) else {
            self.dependencies = None;
            return Ok(());
        };
        deps.hierarchy_changed |= !plan.hierarchy_unchanged;
        deps.clones_changed |= !plan.clone_inputs_unchanged;
        let mut derived =
            db.prepare_cached("SELECT kind,receiver FROM code_rel WHERE src=?1 OR target=?1")?;
        let replaced = plan.edits.iter().filter_map(|edit| match edit {
            crate::refresh::Edit::Replace(id) => Some(id),
            crate::refresh::Edit::Keep => None,
        });
        // Foreign keys clear incoming targets when a definition is replaced.
        // Save the affected sites before SQLite clears them.
        let mut calls = db.prepare_cached("SELECT rowid FROM code_call WHERE target=?")?;
        let mut relations = db.prepare_cached("SELECT rowid FROM code_rel WHERE target=?")?;
        let mut clone_input = db.prepare_cached(
            "SELECT stable_id,body_hash,similarity_sketch FROM code_symbol WHERE id=?",
        )?;
        for id in replaced {
            let before = clone_input.query_row([id], |row| {
                Ok(CloneBefore {
                    stable_id: row.get(0)?,
                    body_hash: row.get(1)?,
                    sketch: row
                        .get_ref(2)?
                        .as_blob_or_null()?
                        .and_then(crate::similarity::Sketch::decode),
                })
            })?;
            deps.clone_before.insert(*id, before);
            deps.replaced.push(*id);
            let mut rows = derived.query([id])?;
            while let Some(row) = rows.next()? {
                let kind = row.get_ref(0)?.as_str()?;
                deps.hierarchy_changed |= kind == "OVERRIDES"
                    || (kind == "IMPLEMENTS" && row.get_ref(1)?.as_str()? == "implicit");
                deps.clones_changed |= kind == "SIMILAR_TO";
            }
            for row in calls.query_map([id], |r| r.get::<_, i64>(0))? {
                deps.calls.push(row?);
            }
            for row in relations.query_map([id], |r| r.get::<_, i64>(0))? {
                deps.relations.push(row?);
            }
        }
        Ok(())
    }

    pub(crate) fn replacing(
        &mut self,
        db: &Connection,
        project: &str,
        path: &str,
        next: &crate::tree::ParsedFile,
    ) -> Result<bool> {
        // Receiver types can affect calls whose method names are in other files.
        if self.paths.len() >= 32
            || Family::of(Path::new(path)).is_some_and(|family| {
                qualified::supports(family) || crate::lang::jvm::index::supports(family)
            })
        {
            return Ok(false);
        }
        let file: i64 = db.query_row(
            "SELECT id FROM code_file WHERE project=? AND path=?",
            params![project, path],
            |r| r.get(0),
        )?;
        let mut bindings =
            db.prepare_cached("SELECT local,module,original FROM code_import WHERE file=?")?;
        let old = bindings
            .query_map([file], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let new = next
            .imports
            .iter()
            .map(|i| (i.local.clone(), i.module.clone(), i.original.clone()))
            .collect();
        if old != new {
            return Ok(false);
        }
        let mut implementations =
            db.prepare_cached("SELECT trait_name,type_name FROM code_impl WHERE file=?")?;
        let old = implementations
            .query_map([file], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        if old
            != next
                .impls
                .iter()
                .map(|i| (i.trait_name.clone(), i.type_name.clone()))
                .collect()
        {
            return Ok(false);
        }
        // Capture references before ON DELETE SET NULL clears their evidence.
        let mut names = db.prepare_cached(
            "SELECT name FROM code_symbol WHERE file=?1
             UNION SELECT name FROM code_call WHERE forwarded=?1
             UNION SELECT name FROM code_call WHERE declared=?1",
        )?;
        for n in names.query_map([file], |r| r.get::<_, String>(0))? {
            self.names.insert(n?);
        }
        self.names
            .extend(next.symbols.iter().map(|s| s.name.clone()));
        self.paths.push(path.to_owned());
        Ok(true)
    }
}

pub fn link(db: &Connection, project: &str, paths: &crate::resolve::PathDeps) -> Result<usize> {
    let (_, candidates) = link_scope(db, project, paths, None)?;
    candidates.ok_or_else(|| anyhow::anyhow!("full linker did not count clone candidates"))
}
/// Diff consumes only resolved calls. Keep the same resolver and call
/// evidence as a full link, skipping the subsequent non-call derivations.
pub(crate) fn link_diff_calls(
    db: &Connection,
    project: &str,
    paths: &crate::resolve::PathDeps,
) -> Result<()> {
    let resolver = Resolver::load(db, project, paths)?;
    let jvm = crate::lang::jvm::index::Index::load(db, project)?;
    link_calls(db, project, &resolver, &jvm, None)?;
    Ok(())
}

pub(crate) fn link_scope(
    db: &Connection,
    project: &str,
    paths: &crate::resolve::PathDeps,
    changes: Option<Changes>,
) -> Result<(usize, Option<usize>)> {
    let mut clock = crate::IndexTimer::start();
    let resolver = Resolver::load(db, project, paths)?;
    let jvm = crate::lang::jvm::index::Index::load(db, project)?;
    clock.lap("graph.resolve", 0);
    let rewritten = link_calls(db, project, &resolver, &jvm, changes.as_ref())?;
    clock.lap("graph.calls", rewritten);
    let deps = changes
        .as_ref()
        .and_then(|changes| changes.dependencies.as_ref());
    let candidates = crate::relations::link(
        db,
        project,
        &resolver,
        &jvm,
        deps,
        changes.as_ref().is_some_and(|c| c.trusted_derived),
    )?;
    clock.lap("graph.relations", 0);
    Ok((rewritten, candidates))
}

fn link_calls(
    db: &Connection,
    project: &str,
    resolver: &Resolver,
    jvm: &crate::lang::jvm::index::Index<i64>,
    changes: Option<&Changes>,
) -> Result<usize> {
    let mut lexical = qualified::Index::default();
    lexical.load_imports(db, project)?;
    let mut shell_functions = shell::Functions::default();
    let mut definitions: HashMap<(u8, String), Vec<Definition>> = HashMap::new();
    let mut methods: HashMap<(u8, String, String), Vec<usize>> = HashMap::new();
    let mut functions: HashMap<i64, HashSet<String>> = HashMap::new();
    let mut stmt=db.prepare("SELECT s.id,s.file,s.name,s.qualified,f.path,s.kind,s.signature FROM code_symbol s JOIN code_file f ON s.file=f.id
        WHERE f.project=? AND (s.kind IN ('function','macro','type','interface','enum','alias','object','module')
           OR (s.kind='field' AND f.path LIKE '%.swift')
           OR (s.kind='variable' AND (f.path LIKE '%.ml' OR f.path LIKE '%.mli'))
           OR (s.kind='variable' AND (f.path LIKE '%.fs' OR f.path LIKE '%.fsi' OR f.path LIKE '%.fsx'))
           OR (s.kind IN ('constructor','field','property','variable') AND f.path LIKE '%.dart')) ORDER BY s.id")?;
    let mut rows = stmt.query([project])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(4)?;
        let qualified: String = r.get(3)?;
        let file: i64 = r.get(1)?;
        let name: String = r.get(2)?;
        let kind = r.get_ref(5)?.as_str()?;
        let id = r.get(0)?;
        if Family::shell(Path::new(&path)).is_some() {
            if kind == "function" {
                shell_functions.add(file, &name, &qualified, id);
            }
            continue;
        }
        if let Some(family) =
            Family::of(Path::new(&path)).filter(|family| qualified::supports(*family))
        {
            lexical.add(
                qualified::Scope {
                    family,
                    file,
                    path: Path::new(&path),
                },
                kind,
                &qualified,
                r.get_ref(6)?.as_str_or_null()?.unwrap_or_default(),
                id,
            );
            continue;
        }
        if !matches!(kind, "function" | "macro" | "type")
            || (kind == "type"
                && matches!(
                    Family::of(Path::new(&path)),
                    Some(Family::Kotlin | Family::Python)
                ))
        {
            // Kotlin and Python classes are resolved through CONSTRUCTS.
            continue;
        }
        if kind == "function" {
            functions.entry(file).or_default().insert(qualified.clone());
        }
        let lang = language(&path);
        let def = Definition {
            id,
            file,
            owner: owner(&qualified).to_string(),
            qualified: qualified.clone(),
            root: crate::resolve::rust_root(Path::new(&path)).to_owned(),
            module: Path::new(&path)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        };
        let idx = definitions.entry((lang, name.clone())).or_default().len();
        if !def.owner.is_empty() {
            methods
                .entry((lang, def.owner.clone(), name.clone()))
                .or_default()
                .push(idx);
        }
        definitions.entry((lang, name)).or_default().push(def);
    }
    let mut trait_impls: HashMap<(u8, String), Vec<String>> = HashMap::new();
    let mut parents: HashMap<(u8, String), Vec<String>> = HashMap::new();
    if db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_impl'")?
        .exists([])?
    {
        let mut stmt = db.prepare(
            "SELECT f.path,i.trait_name,i.type_name FROM code_impl i
             JOIN code_file f ON f.id=i.file WHERE f.project=?",
        )?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let path: String = r.get(0)?;
            let lang = language(&path);
            let head = type_name(&r.get::<_, String>(1)?).to_string();
            let child = type_name(&r.get::<_, String>(2)?).to_string();
            if lang == 1 {
                trait_impls.entry((lang, head)).or_default().push(child);
            } else {
                parents.entry((lang, child)).or_default().push(head);
            }
        }
    }
    let mut query = String::from(
        "SELECT c.rowid,s.file,s.qualified,f.path,c.name,c.receiver,c.target,c.resolution,c.confidence,c.forwarded,c.declared,c.inference,c.inferred_type,NULL FROM code_call c
        JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=?1",
    );
    let mut args = vec![project.to_owned()];
    let deps = changes.and_then(|changes| changes.dependencies.as_ref());
    if let Some(deps) = deps {
        deps.filter(&mut query, &mut args, false)?;
    } else if let Some(changes) = changes {
        // Renamed and default imports may call a definition by a different
        // name. Include these sites even when the old target was ambiguous.
        query.push_str(
            " AND c.rowid IN (
                SELECT rowid FROM code_call WHERE name IN (SELECT value FROM json_each(?2))
                UNION ALL SELECT e.rowid FROM code_file p CROSS JOIN code_symbol d ON d.file=p.id
                  CROSS JOIN code_call e ON e.caller=d.id
                  WHERE p.project=?1 AND p.path IN (SELECT value FROM json_each(?3))
                UNION ALL SELECT rowid FROM code_call WHERE receiver='' AND name IN (
                    SELECT i.local FROM code_import i JOIN code_file p ON p.id=i.file
                    WHERE p.project=?1 AND i.original!=i.local AND i.original!='*'
                )
            )",
        );
        args.push(serde_json::to_string(&changes.names)?);
        args.push(serde_json::to_string(&changes.paths)?);
    }
    // Resolve awaited calls and forwarded arguments with the same call linker.
    query.push_str(
        " UNION ALL
         SELECT r.rowid,s.file,s.qualified,f.path,r.name,r.receiver,r.target,r.resolution,
                r.confidence,NULL,NULL,r.inference,r.inferred_type,r.kind
         FROM code_rel r JOIN code_symbol s ON s.id=r.src JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND (
            r.kind='ASYNC_CALLS' OR (r.kind='DATA_FLOWS' AND r.resolution IS NOT 'return_flow')
         )",
    );
    if let Some(deps) = deps {
        deps.filter(&mut query, &mut args, true)?;
    }
    let mut calls = db.prepare(&query)?;
    let mut updates = Vec::new();
    let mut rows = calls.query(rusqlite::params_from_iter(args))?;
    while let Some(r) = rows.next()? {
        let relation_kind = r.get_ref(13)?.as_str_or_null()?;
        let relation = relation_kind.is_some();
        let file: i64 = r.get(1)?;
        let caller: String = r.get(2)?;
        let receiver: String = r.get(5)?;
        let path = r.get_ref(3)?.as_str()?;
        let name = r.get_ref(4)?.as_str()?;
        let inference = r.get_ref(11)?.as_str_or_null()?;
        let inferred_type = r.get_ref(12)?.as_str_or_null()?;
        let path_ref = Path::new(path);
        let scoped_target = if crate::lang::jvm::index::typed(inference) {
            let scope = crate::lang::jvm::index::Scope {
                file,
                caller: &caller,
            };
            Some(
                inferred_type
                    .and_then(|ty| jvm.member(scope, ty, name, false, inference))
                    .map(|target| (target, "receiver_type", 0.95)),
            )
        } else if Family::shell(path_ref).is_some() {
            Some(
                shell_functions
                    .resolve(file, name, resolver.shell_sources(file))
                    .map(|(id, imported)| {
                        (
                            id,
                            if imported {
                                "explicit_import"
                            } else {
                                "local_scope"
                            },
                            0.95,
                        )
                    }),
            )
        } else {
            Family::of(path_ref)
                .filter(|family| qualified::supports(*family))
                .map(|family| {
                    lexical
                        .resolve_call(
                            qualified::Scope {
                                family,
                                file,
                                path: path_ref,
                            },
                            &caller,
                            &receiver,
                            name,
                            false,
                            inference,
                        )
                        .map(|id| (id, "qualified_name", 0.95))
                })
        };
        if let Some(scoped_target) = scoped_target {
            let (target, basis, confidence) = match (scoped_target, relation_kind) {
                (Some((id, _, confidence)), Some("DATA_FLOWS")) => {
                    (Some(id), Some("argument_flow"), Some(confidence))
                }
                (Some((id, basis, confidence)), _) => (Some(id), Some(basis), Some(confidence)),
                (None, Some(_)) => (None, Some("unresolved"), Some(0.0)),
                (None, None) => (None, None, None),
            };
            if target != r.get(6)?
                || basis != r.get_ref(7)?.as_str_or_null()?
                || confidence != r.get(8)?
            {
                updates.push((
                    relation,
                    r.get::<_, i64>(0)?,
                    target,
                    basis.map(str::to_owned),
                    confidence,
                    None,
                    None,
                ));
            }
            continue;
        }
        let receiver_for_lookup = inferred_type.unwrap_or(receiver.as_str());
        let lookup = resolver.lookup(file, path, receiver_for_lookup, name);
        let typed = typed_receiver(receiver_for_lookup, inference);
        let candidates = match &lookup {
            Lookup::Missing => None,
            Lookup::Bound(target) => definitions.get(&(language(path), target.name.clone())),
            Lookup::Unbound | Lookup::SameFile => {
                definitions.get(&(language(path), name.to_string()))
            }
        };
        let receiver_norm = if let Some(ty) = inferred_type {
            ty
        } else if !path.ends_with(".rs")
            && receiver.starts_with(char::is_lowercase)
            && !matches!(receiver.as_str(), "self" | "this")
            && inference.is_none()
        {
            "*"
        } else {
            receiver.as_str()
        };
        let recv_ty = type_name(receiver_norm);
        let mut best = 0;
        let mut link = None;
        let bound = match &lookup {
            Lookup::Bound(t) => Some(t),
            _ => None,
        };
        let caller_owner = owner(&caller);
        let bump = |d: &Definition, strength: i32| {
            strength
                + if d.file == file && receiver_norm != "*" {
                    1
                } else {
                    0
                }
        };
        for d in candidates.into_iter().flatten() {
            // Priority breaks resolution ties. Confidence only controls retrieval.
            let matched = match receiver_norm {
                _ if matches!(&lookup,Lookup::Bound(t) if d.file==t.file && d.owner==t.owner) => {
                    if path.ends_with(".go") && bound.unwrap().manifest.is_some() {
                        Some((8, "go_import", 0.95))
                    } else if path.ends_with(".go") && !bound.unwrap().imported {
                        Some((8, "go_package", 0.9))
                    } else if bound.unwrap().manifest.is_some() {
                        Some((8, "path_dependency", 0.85))
                    } else if bound.unwrap().imported {
                        Some((8, "explicit_import", 1.0))
                    } else {
                        Some((8, "qualified_name", 0.95))
                    }
                }
                _ if path.ends_with(".rs")
                    && matches!(&lookup,Lookup::Bound(t)
                    if !t.owner.is_empty() && d.owner==t.owner && resolver.implements(d.file,t,file)) =>
                {
                    Some((7, "imported_impl", 0.9))
                }
                _ if matches!(lookup, Lookup::Bound(_)) && !typed => continue,
                _ if matches!(lookup, Lookup::SameFile) && d.file != file => continue,
                _ if path.ends_with(".rs")
                    && !typed
                    && crate::resolve::rust_root(Path::new(path)) != d.root =>
                {
                    continue;
                }
                "self" | "Self" | "this" if !d.owner.is_empty() && d.owner == caller_owner => {
                    Some((5, "receiver_type", 0.9))
                }
                "self" | "Self" | "this" => continue,
                "" if d.owner == caller && d.file == file => Some((3, "local_scope", 0.95)),
                "" if d.owner.is_empty() && d.file == file => Some((2, "local_scope", 0.9)),
                "" if d.file == file
                    && crate::lang::Family::of(Path::new(path))
                        == Some(crate::lang::Family::Cobol) =>
                {
                    Some((3, "local_scope", 0.95))
                }
                "" if d.owner.is_empty() => Some((1, "unique_name", 0.35)),
                // A local function inside another function isn't a method.
                "*" if !common_method(name)
                    && d.qualified != caller
                    && !d.owner.is_empty()
                    && !functions
                        .get(&d.file)
                        .is_some_and(|scopes| scopes.contains(&d.owner)) =>
                {
                    Some((1, "heuristic", 0.12))
                }
                "" | "*" => continue,
                s if type_name(s) == d.owner || recv_ty == d.owner => {
                    Some((4, inference.unwrap_or("receiver_type"), 0.75))
                }
                s if inference.is_none() && d.owner.is_empty() && s == d.module => {
                    Some((4, "qualified_name", 0.7))
                }
                _ => continue,
            };
            if let Some((strength, basis, confidence)) = matched {
                let priority = bump(d, strength);
                if priority > best {
                    best = priority;
                    link = Some((d.id, basis, confidence));
                } else if priority == best {
                    link = None;
                }
            }
        }
        if link.is_none()
            && typed
            && !matches!(lookup, Lookup::Missing)
            && !matches!(receiver_norm, "" | "*")
        {
            let lang = language(path);
            let mut owners = vec![recv_ty.to_string()];
            if matches!(receiver_norm, "self" | "Self" | "this") && !caller_owner.is_empty() {
                owners.push(caller_owner.to_string());
            }
            if lang == 1
                && let Some(types) = trait_impls.get(&(lang, recv_ty.to_string()))
            {
                owners.extend(types.iter().cloned());
            }
            let start =
                if matches!(receiver_norm, "self" | "Self" | "this") && !caller_owner.is_empty() {
                    caller_owner.to_string()
                } else {
                    recv_ty.to_string()
                };
            let mut walk = vec![start];
            let mut seen_parent = HashSet::new();
            while let Some(current) = walk.pop() {
                if !seen_parent.insert(current.clone()) {
                    continue;
                }
                if let Some(bases) = parents.get(&(lang, current)) {
                    for base in bases {
                        owners.push(base.clone());
                        walk.push(base.clone());
                    }
                }
            }
            let mut seen = HashSet::new();
            for own in owners {
                if !seen.insert(own.clone()) {
                    continue;
                }
                let Some(indexes) = methods.get(&(lang, own.clone(), name.to_string())) else {
                    continue;
                };
                let defs = definitions.get(&(lang, name.to_string()));
                for idx in indexes {
                    let Some(d) = defs.and_then(|all| all.get(*idx)) else {
                        continue;
                    };
                    if let Some(t) = bound
                        && !t.owner.is_empty()
                        && d.owner != t.owner
                    {
                        continue;
                    }
                    if path.ends_with(".rs")
                        && !d.root.as_os_str().is_empty()
                        && crate::resolve::rust_root(Path::new(path)) != d.root
                        && bound.is_none()
                        && inference.is_none()
                        && !recv_ty.chars().next().is_some_and(char::is_uppercase)
                    {
                        continue;
                    }
                    if let Some(t) = bound
                        && !t.owner.is_empty()
                        && d.file != t.file
                        && d.owner != caller_owner
                        && !resolver.implements(d.file, t, file)
                    {
                        continue;
                    }
                    let basis = if own != recv_ty && own != caller_owner {
                        "trait_dispatch"
                    } else {
                        inference.unwrap_or("receiver_type")
                    };
                    let priority = bump(d, 6);
                    if priority > best {
                        best = priority;
                        link = Some((d.id, basis, 0.86));
                    } else if priority == best {
                        link = None;
                    }
                }
            }
        }
        let target = link.map(|l| l.0);
        let basis = link
            .map(|l| {
                if inference == Some("closure_parameter") {
                    "closure_parameter"
                } else if matches!(
                    l.1,
                    "go_import"
                        | "go_package"
                        | "trait_dispatch"
                        | "imported_impl"
                        | "explicit_import"
                ) {
                    l.1
                } else {
                    inference.unwrap_or(l.1)
                }
            })
            .or(relation.then_some("unresolved"));
        let confidence: Option<f64> = link
            .map(|l| match inference {
                Some("constructor") => 0.68,
                Some(_) => 0.88,
                None => l.2,
            })
            .or(relation.then_some(0.0));
        let (target, basis, confidence) = if relation_kind == Some("DATA_FLOWS") {
            if target.is_some() && confidence.is_some_and(|value| value >= 0.8) {
                (target, Some("argument_flow"), confidence)
            } else {
                (None, Some("unresolved"), Some(0.0))
            }
        } else {
            (target, basis, confidence)
        };
        // A forwarded import and a separate impl can both depend on files
        // other than the two endpoints. Verify those files at query time too.
        let forwarded = link.and_then(|_| bound?.forwarded);
        let declared = bound
            .filter(|_| link.is_some_and(|l| l.1 == "imported_impl"))
            .map(|t| t.file)
            .or_else(|| link.and_then(|_| bound?.manifest));
        if target != r.get(6)?
            || basis != r.get_ref(7)?.as_str_or_null()?
            || confidence != r.get(8)?
            || (!relation && (forwarded != r.get(9)? || declared != r.get(10)?))
        {
            updates.push((
                relation,
                r.get::<_, i64>(0)?,
                target,
                basis.map(str::to_owned),
                confidence,
                forwarded,
                declared,
            ));
        }
    }
    drop(rows);
    let mut write = db.prepare("UPDATE code_call SET target=?,resolution=?,confidence=?,forwarded=?,declared=? WHERE rowid=?")?;
    let rewritten = updates.len();
    let mut write_relation =
        db.prepare("UPDATE code_rel SET target=?,resolution=?,confidence=? WHERE rowid=?")?;
    for (relation, id, target, basis, confidence, forwarded, declared) in updates {
        if relation {
            write_relation.execute(params![target, basis, confidence, id])?;
        } else {
            write.execute(params![target, basis, confidence, forwarded, declared, id])?;
        }
    }
    Ok(rewritten)
}
