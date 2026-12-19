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
    /// Parser label such as `constructor` or `field_type`. Owned so blob caches
    /// can round-trip it.
    #[serde(default)]
    pub inference: Option<String>,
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
        Some("go") => 4,
        _ => 3,
    }
}
fn owner(name: &str) -> &str {
    name.rsplit_once("::")
        .map_or("", |(scope, _)| scope.split('<').next().unwrap_or_default())
}

/// Restrict small edits to their new callers and possible incoming edges.
/// A path or import change can alter module resolution anywhere, so in
/// those cases discard the filter and link the entire project.
#[derive(Default)]
pub(crate) struct Changes {
    names: HashSet<String>,
    paths: Vec<String>,
}

impl Changes {
    pub(crate) fn replacing(
        &mut self,
        db: &Connection,
        project: &str,
        path: &str,
        next: &crate::tree::ParsedFile,
    ) -> Result<bool> {
        if self.paths.len() >= 32 {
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

pub fn link(
    db: &Connection,
    project: &str,
    paths: &crate::resolve::PathDeps,
    changes: Option<Changes>,
) -> Result<()> {
    let resolver = Resolver::load(db, project, paths)?;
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
    let mut query = String::from(
        "SELECT c.rowid,s.file,s.qualified,f.path,c.name,c.receiver,c.target,c.resolution,c.confidence,c.forwarded,c.declared,c.inference FROM code_call c
        JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=?1",
    );
    let mut args = vec![project.to_owned()];
    if let Some(changes) = changes {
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
    let mut calls = db.prepare(&query)?;
    let mut updates = Vec::new();
    let mut rows = calls.query(rusqlite::params_from_iter(args))?;
    while let Some(r) = rows.next()? {
        let file: i64 = r.get(1)?;
        let caller: String = r.get(2)?;
        let receiver: String = r.get(5)?;
        let path = r.get_ref(3)?.as_str()?;
        let name = r.get_ref(4)?.as_str()?;
        let inference = r.get_ref(11)?.as_str_or_null()?;
        let lookup = resolver.lookup(file, path, &receiver, name);
        let candidates = match &lookup {
            Lookup::Missing => None,
            Lookup::Bound(target) => definitions.get(&(language(path), target.name.clone())),
            Lookup::Unbound => definitions.get(&(language(path), name.to_string())),
        };
        let receiver = if !path.ends_with(".rs")
            && receiver.starts_with(char::is_lowercase)
            && !matches!(receiver.as_str(), "self" | "this")
        {
            "*"
        } else {
            receiver.as_str()
        };
        let mut best = 0;
        let mut link = None;
        let bound = match &lookup {
            Lookup::Bound(t) => Some(t),
            _ => None,
        };
        for d in candidates.into_iter().flatten() {
            // Priority breaks resolution ties. Confidence only controls retrieval.
            let (strength, basis, confidence) = match receiver {
                _ if matches!(&lookup,Lookup::Bound(t) if d.file==t.file && d.owner==t.owner) => {
                    if path.ends_with(".go") {
                        if bound.unwrap().imported {
                            (8, "go_import", 0.95)
                        } else {
                            (8, "go_package", 0.9)
                        }
                    } else if bound.unwrap().manifest.is_some() {
                        (8, "path_dependency", 0.85)
                    } else if bound.unwrap().imported {
                        (8, "explicit_import", 1.0)
                    } else {
                        (8, "qualified_name", 0.95)
                    }
                }
                _ if path.ends_with(".rs")
                    && matches!(&lookup,Lookup::Bound(t)
                    if !t.owner.is_empty() && d.owner==t.owner && resolver.implements(d.file,t,file)) =>
                {
                    (7, "imported_impl", 0.9)
                }
                _ if matches!(lookup, Lookup::Bound(_)) => continue,
                _ if path.ends_with(".rs")
                    && crate::resolve::rust_root(Path::new(path)) != d.root =>
                {
                    continue;
                }
                "self" | "Self" | "this" if !d.owner.is_empty() && d.owner == owner(&caller) => {
                    (5, "receiver_type", 0.9)
                }
                "self" | "Self" | "this" => continue,
                "" if d.owner == caller && d.file == file => (3, "local_scope", 0.95),
                "" if d.owner.is_empty() && d.file == file => (2, "local_scope", 0.9),
                "" if d.owner.is_empty() => (1, "unique_name", 0.35),
                // A local function inside another function isn't a method.
                "*" if !d.owner.is_empty()
                    && !functions
                        .get(&d.file)
                        .is_some_and(|scopes| scopes.contains(&d.owner)) =>
                {
                    (1, "heuristic", 0.12)
                }
                "" | "*" => continue,
                s if s == d.owner => (4, "receiver_type", 0.75),
                s if inference.is_none() && d.owner.is_empty() && s == d.module => {
                    (4, "qualified_name", 0.7)
                }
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
                link = Some((d.id, basis, confidence));
            } else if priority == best {
                link = None;
            }
        }
        let target = link.map(|l| l.0);
        let basis = link.map(|l| inference.unwrap_or(l.1));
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
    for (id, target, basis, confidence, forwarded, declared) in updates {
        write.execute(params![target, basis, confidence, forwarded, declared, id])?;
    }
    Ok(())
}
