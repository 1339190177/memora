//! Resolve direct calls within one project. Preserve ambiguous sites without
//! traversing them. Re-link unchanged callers when definitions change.
use crate::resolve::{Lookup, Resolver};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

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
    match Path::new(path).extension().and_then(|s| s.to_str()) {
        Some("rs") => 1,
        Some("py") => 2,
        _ => 3,
    }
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

pub fn link(db: &Connection, project: &str, paths: &crate::resolve::PathDeps) -> Result<()> {
    link_scope(db, project, paths, None, None, true).map(|_| ())
}

/// Re-resolve only calls that can change after a subset of files was rewritten.
/// Unchanged callers whose names and targets were untouched keep their edges.
pub fn link_changed(
    db: &Connection,
    project: &str,
    paths: &crate::resolve::PathDeps,
    changed_paths: &[String],
    affected_names: &std::collections::BTreeSet<String>,
    body_only: bool,
) -> Result<usize> {
    link_scope(
        db,
        project,
        paths,
        Some(changed_paths),
        Some(affected_names),
        body_only,
    )
}

fn link_scope(
    db: &Connection,
    project: &str,
    paths: &crate::resolve::PathDeps,
    changed_paths: Option<&[String]>,
    affected_names: Option<&std::collections::BTreeSet<String>>,
    body_only: bool,
) -> Result<usize> {
    let resolver = Resolver::load(db, project, paths)?;
    let mut definitions: HashMap<(u8, String), Vec<Definition>> = HashMap::new();
    let mut methods: HashMap<(u8, String, String), Vec<usize>> = HashMap::new();
    let mut functions: HashMap<i64, HashSet<String>> = HashMap::new();
    let mut stmt=db.prepare("SELECT s.id,s.file,s.name,s.qualified,f.path,s.kind FROM code_symbol s JOIN code_file f ON s.file=f.id
        WHERE f.project=? AND s.kind IN ('function','macro','type')")?;
    let mut rows = stmt.query([project])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(4)?;
        let qualified: String = r.get(3)?;
        let file: i64 = r.get(1)?;
        let name: String = r.get(2)?;
        if r.get_ref(5)?.as_str()? == "function" {
            functions.entry(file).or_default().insert(qualified.clone());
        }
        let lang = language(&path);
        let def = Definition {
            id: r.get(0)?,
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
    let mut calls = db.prepare(
        "SELECT c.rowid,s.file,s.qualified,f.path,c.name,c.receiver,c.target,c.resolution,c.confidence,c.forwarded,c.declared,c.inference,c.inferred_type FROM code_call c
        JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=?",
    )?;
    let mut updates = Vec::new();
    let mut rows = calls.query([project])?;
    let changed: HashSet<&str> = changed_paths
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .collect();
    let mut importers = HashSet::new();
    let mut dirty_crates = HashSet::new();
    if !changed.is_empty() {
        let mut stmt = db.prepare(
            "SELECT DISTINCT f.path FROM code_import i
             JOIN code_file f ON f.id=i.file
             JOIN code_file t ON t.id=i.target
             WHERE f.project=?1 AND t.path=?2",
        )?;
        for path in &changed {
            let mut found = stmt.query(params![project, path])?;
            while let Some(row) = found.next()? {
                importers.insert(row.get::<_, String>(0)?);
            }
            if !body_only && path.ends_with(".rs") {
                dirty_crates.insert(
                    crate::resolve::rust_root(Path::new(path))
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    while let Some(r) = rows.next()? {
        let file: i64 = r.get(1)?;
        let caller: String = r.get(2)?;
        let receiver: String = r.get(5)?;
        let path = r.get_ref(3)?.as_str()?;
        let name = r.get_ref(4)?.as_str()?;
        if let Some(names) = affected_names {
            let target_missing = r.get::<_, Option<i64>>(6)?.is_none();
            let crate_dirty = path.ends_with(".rs")
                && dirty_crates.contains(
                    &crate::resolve::rust_root(Path::new(path))
                        .to_string_lossy()
                        .into_owned(),
                );
            if !changed.contains(path)
                && !importers.contains(path)
                && !names.contains(name)
                && !target_missing
                && !crate_dirty
            {
                continue;
            }
        }
        let inference = r.get_ref(11)?.as_str_or_null()?;
        let inferred_type = r.get_ref(12)?.as_str_or_null()?;
        let receiver_for_lookup = inferred_type.unwrap_or(receiver.as_str());
        let lookup = resolver.lookup(file, path, receiver_for_lookup, name);
        let typed = typed_receiver(receiver_for_lookup, inference);
        let candidates = match &lookup {
            Lookup::Missing => None,
            Lookup::Bound(target) => definitions.get(&(language(path), target.name.clone())),
            Lookup::Unbound => definitions.get(&(language(path), name.to_string())),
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
                    if bound.unwrap().manifest.is_some() {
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
        let basis = link.map(|l| {
            if matches!(l.1, "trait_dispatch" | "imported_impl" | "explicit_import") {
                l.1
            } else {
                inference.unwrap_or(l.1)
            }
        });
        let confidence: Option<f64> = link.map(|l| match inference {
            Some("constructor") => 0.68,
            Some(_) => 0.88,
            None => l.2,
        });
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
            || forwarded != r.get(9)?
            || declared != r.get(10)?
        {
            updates.push((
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
    for (id, target, basis, confidence, forwarded, declared) in updates {
        write.execute(params![target, basis, confidence, forwarded, declared, id])?;
    }
    Ok(rewritten)
}
