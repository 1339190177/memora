//! Resolve top-level Go calls only in the caller's directory or an
//! explicitly imported package in its tracked module. No go command,
//! external dependencies, build-tag selection or dynamic dispatch.
use crate::resolve::{Lookup, Target};
use anyhow::Result;
use rusqlite::Connection;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(super) fn record_module(db: &Connection, file: i64, manifest: &Path, src: &str) -> Result<()> {
    if manifest.ends_with("go.mod")
        && let Some(module) =
            crate::resolve::parse_go_module(src).filter(|m| !memora_storage::sensitive(m))
    {
        db.execute(
            "INSERT INTO code_go_module(file,module) VALUES(?,?)",
            rusqlite::params![file, module],
        )?;
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Packages {
    modules: HashMap<PathBuf, (String, i64)>,
    imports: HashMap<i64, HashMap<String, Option<String>>>,
    definitions: HashMap<PathBuf, HashMap<String, Option<i64>>>,
}

impl Packages {
    pub(crate) fn load(db: &Connection, project: &str) -> Result<Self> {
        let mut go = Self::default();
        let mut stmt = db.prepare("SELECT f.path,m.module,f.id FROM code_go_module m JOIN code_file f ON m.file=f.id WHERE f.project=?")?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let path = Path::new(r.get_ref(0)?.as_str()?);
            go.modules
                .insert(path.parent().unwrap().into(), (r.get(1)?, r.get(2)?));
        }
        let mut stmt = db.prepare("SELECT f.path,s.name,f.id FROM code_file f CROSS JOIN code_symbol s ON s.file=f.id
             WHERE f.project=? AND f.path GLOB '*.go' AND s.qualified=s.name AND s.kind IN ('function','type')")?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let path = Path::new(r.get_ref(0)?.as_str()?);
            go.definitions
                .entry(path.parent().unwrap().into())
                .or_default()
                .entry(r.get(1)?)
                .and_modify(|id| *id = None)
                .or_insert(Some(r.get(2)?));
        }
        Ok(go)
    }

    pub(crate) fn import(&mut self, file: i64, local: String, module: &str) {
        self.imports
            .entry(file)
            .or_default()
            .entry(local)
            .and_modify(|v| *v = None)
            .or_insert_with(|| Some(module.into()));
    }

    pub(crate) fn has_module(&self, path: &Path) -> bool {
        path.ancestors().any(|p| self.modules.contains_key(p))
    }

    pub(crate) fn lookup(&self, file: i64, path: &Path, receiver: &str, name: &str) -> Lookup {
        self.resolve(file, path, receiver, name)
            .map_or(Lookup::Missing, Lookup::Bound)
    }

    fn resolve(&self, file: i64, path: &Path, receiver: &str, name: &str) -> Option<Target> {
        let dir = path.parent()?;
        let (package, manifest) = if receiver.is_empty() {
            (dir.to_owned(), None)
        } else {
            let import = self.imports.get(&file)?.get(receiver)?.as_deref()?;
            if !name.starts_with(char::is_uppercase) {
                return None;
            }
            let root = dir.ancestors().find(|p| self.modules.contains_key(*p))?;
            let (module, id) = self.modules.get(root)?;
            let suffix = import.strip_prefix(module.as_str())?;
            let mut target = root.to_owned();
            if !suffix.is_empty() {
                for part in suffix.strip_prefix('/')?.split('/') {
                    if matches!(part, "" | "." | "..") || part.contains('\\') {
                        return None;
                    }
                    target.push(part);
                    if self.modules.contains_key(&target) {
                        return None;
                    }
                }
            }
            (target, Some(*id))
        };
        let target = self
            .definitions
            .get(&package)?
            .get(name)
            .copied()
            .flatten()?;
        Some(Target {
            file: target,
            name: name.into(),
            owner: String::new(),
            forwarded: None,
            imported: manifest.is_some(),
            manifest,
        })
    }
}
