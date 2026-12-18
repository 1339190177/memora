//! Resolve direct calls within one project. Preserve ambiguous sites without
//! traversing them. Re-link unchanged callers when definitions change.
use crate::resolve::{Lookup, Resolver};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Debug, Ord, PartialOrd, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub name: String,
    pub receiver: String,
    pub line: usize,
}

struct Definition {
    id: i64,
    file: i64,
    owner: String,
    module: String,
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
    name.rsplit_once("::")
        .map_or("", |(scope, _)| scope.split('<').next().unwrap_or_default())
}

pub fn link(db: &Connection, project: &str) -> Result<()> {
    let resolver = Resolver::load(db, project)?;
    let mut definitions: HashMap<(u8, String), Vec<Definition>> = HashMap::new();
    let mut functions: HashMap<i64, HashSet<String>> = HashMap::new();
    let mut stmt=db.prepare("SELECT s.id,s.file,s.name,s.qualified,f.path,s.kind FROM code_symbol s JOIN code_file f ON s.file=f.id
        WHERE f.project=? AND s.kind IN ('function','macro','type')")?;
    let mut rows = stmt.query([project])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(4)?;
        let qualified: String = r.get(3)?;
        let file: i64 = r.get(1)?;
        if r.get_ref(5)?.as_str()? == "function" {
            functions.entry(file).or_default().insert(qualified.clone());
        }
        definitions
            .entry((language(&path), r.get(2)?))
            .or_default()
            .push(Definition {
                id: r.get(0)?,
                file,
                owner: owner(&qualified).to_string(),
                root: crate::resolve::rust_root(Path::new(&path)).to_owned(),
                module: Path::new(&path)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            });
    }
    let mut calls = db.prepare(
        "SELECT c.rowid,s.file,s.qualified,f.path,c.name,c.receiver,c.target FROM code_call c
        JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=?",
    )?;
    let mut updates = Vec::new();
    let mut rows = calls.query([project])?;
    while let Some(r) = rows.next()? {
        let file: i64 = r.get(1)?;
        let caller = r.get_ref(2)?.as_str()?;
        let receiver = r.get_ref(5)?.as_str()?;
        let path = r.get_ref(3)?.as_str()?;
        let name = r.get_ref(4)?.as_str()?;
        let lookup = resolver.lookup(file, path, receiver, name);
        let candidates = match &lookup {
            Lookup::Missing => None,
            Lookup::Bound(target) => definitions.get(&(language(path), target.name.clone())),
            Lookup::Unbound => definitions.get(&(language(path), name.to_string())),
        };
        let rust = path.ends_with(".rs");
        let root = (rust && candidates.is_some() && matches!(lookup, Lookup::Unbound))
            .then(|| crate::resolve::rust_root(Path::new(path)));
        let receiver = if !rust
            && receiver.starts_with(char::is_lowercase)
            && !matches!(receiver, "self" | "this")
        {
            "*"
        } else {
            receiver
        };
        let mut best = 0;
        let mut target = None;
        for d in candidates.into_iter().flatten() {
            let strength = match receiver {
                _ if matches!(&lookup,Lookup::Bound(t) if d.file==t.file && d.owner==t.owner) => 8,
                _ if rust
                    && matches!(&lookup,Lookup::Bound(t)
                    if !t.owner.is_empty() && d.owner==t.owner && resolver.implements(d.file,t)) =>
                {
                    7
                }
                _ if matches!(lookup, Lookup::Bound(_)) => continue,
                _ if root.is_some_and(|root| root != d.root) => continue,
                "self" | "Self" | "this" if !d.owner.is_empty() && d.owner == owner(caller) => 5,
                "self" | "Self" | "this" => continue,
                "" if d.owner.is_empty() || d.owner == caller => 1,
                // A local function inside another function isn't a method.
                "*" if !d.owner.is_empty()
                    && !functions
                        .get(&d.file)
                        .is_some_and(|scopes| scopes.contains(&d.owner)) =>
                {
                    1
                }
                "" | "*" => continue,
                s if s == d.owner || (d.owner.is_empty() && s == d.module) => 4,
                _ => continue,
            };
            let priority = strength
                + if d.file == file && receiver != "*" {
                    1
                } else {
                    0
                };
            if priority > best {
                best = priority;
                target = Some(d.id);
            } else if priority == best {
                target = None;
            }
        }
        if target != r.get::<_, Option<i64>>(6)? {
            updates.push((r.get::<_, i64>(0)?, target));
        }
    }
    drop(rows);
    let mut write = db.prepare("UPDATE code_call SET target=? WHERE rowid=?")?;
    for (id, target) in updates {
        write.execute(params![target, id])?;
    }
    Ok(())
}
