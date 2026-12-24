//! Resolve top-level Go calls only in the caller's named package or an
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
    file_packages: HashMap<i64, FilePackage>,
    importable_packages: HashMap<PathBuf, Option<String>>,
    definitions: HashMap<PathBuf, HashMap<String, PackageDefinitions>>,
}

#[derive(Default)]
struct PackageDefinitions {
    production: HashMap<String, Option<i64>>,
    tests: HashMap<String, Option<i64>>,
}

struct FilePackage {
    directory: PathBuf,
    name: String,
    test: bool,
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
        let mut stmt = db.prepare(
            "SELECT f.id,f.path,p.package FROM code_package p
             JOIN code_file f ON f.id=p.file WHERE f.project=? AND f.path GLOB '*.go'",
        )?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let path = r.get_ref(1)?.as_str()?;
            let directory = Path::new(path).parent().unwrap().to_owned();
            let name: String = r.get(2)?;
            let test = path.ends_with("_test.go");
            if !test {
                go.importable_packages
                    .entry(directory.clone())
                    .and_modify(|package| {
                        if package.as_deref() != Some(name.as_str()) {
                            *package = None;
                        }
                    })
                    .or_insert_with(|| Some(name.clone()));
            }
            go.file_packages.insert(
                r.get(0)?,
                FilePackage {
                    directory,
                    name,
                    test,
                },
            );
        }
        let mut stmt = db.prepare("SELECT s.name,f.id FROM code_file f CROSS JOIN code_symbol s ON s.file=f.id
             WHERE f.project=? AND f.path GLOB '*.go' AND s.qualified=s.name AND s.kind IN ('function','type')")?;
        let mut rows = stmt.query([project])?;
        while let Some(r) = rows.next()? {
            let id = r.get(1)?;
            let Some(package) = go.file_packages.get(&id) else {
                continue;
            };
            let definitions = go
                .definitions
                .entry(package.directory.clone())
                .or_default()
                .entry(package.name.clone())
                .or_default();
            let group = if package.test {
                &mut definitions.tests
            } else {
                &mut definitions.production
            };
            group
                .entry(r.get(0)?)
                .and_modify(|id| *id = None)
                .or_insert(Some(id));
        }
        Ok(go)
    }

    pub(crate) fn import(
        &mut self,
        file: i64,
        path: &Path,
        mut local: String,
        module: &str,
        implicit: bool,
    ) {
        if implicit
            && let Some((dir, _)) = self.import_directory(path, module)
            && let Some(Some(name)) = self.importable_packages.get(&dir)
        {
            local.clone_from(name);
        }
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
        let (directory, package, include_tests, manifest) = if receiver.is_empty() {
            let package = self.file_packages.get(&file)?;
            (
                package.directory.clone(),
                package.name.as_str(),
                package.test,
                None,
            )
        } else {
            if !name.starts_with(char::is_uppercase) {
                return None;
            }
            let (dir, manifest) = self.imported_directory(file, path, receiver)?;
            let package = self.importable_packages.get(&dir)?.as_deref()?;
            (dir, package, false, Some(manifest))
        };
        let definitions = self.definitions.get(&directory)?.get(package)?;
        let production = definitions.production.get(name);
        let tests = include_tests.then(|| definitions.tests.get(name)).flatten();
        let target = match (production, tests) {
            (Some(Some(id)), None) | (None, Some(Some(id))) => *id,
            _ => return None,
        };
        Some(Target {
            file: target,
            name: name.into(),
            owner: String::new(),
            forwarded: None,
            imported: manifest.is_some(),
            manifest,
        })
    }
    fn imported_directory(&self, file: i64, path: &Path, receiver: &str) -> Option<(PathBuf, i64)> {
        self.import_directory(path, self.imports.get(&file)?.get(receiver)?.as_deref()?)
    }

    fn import_directory(&self, path: &Path, import: &str) -> Option<(PathBuf, i64)> {
        let root = path
            .parent()?
            .ancestors()
            .find(|dir| self.modules.contains_key(*dir))?;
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
        Some((target, *id))
    }

    pub(crate) fn field_scope<'a>(
        &'a self,
        file: i64,
        path: &Path,
        owner: &'a str,
        member: &str,
    ) -> Option<(&'a str, impl Fn(i64) -> bool + 'a)> {
        let (owner, directory, name, allow_test) = if let Some((alias, owner)) =
            owner.split_once('.')
        {
            if !owner.starts_with(char::is_uppercase) || !member.starts_with(char::is_uppercase) {
                return None;
            }
            let (directory, _) = self.imported_directory(file, path, alias)?;
            let name = self.importable_packages.get(&directory)?.as_deref()?;
            (owner, directory, name, false)
        } else {
            let package = self.file_packages.get(&file)?;
            (
                owner,
                package.directory.clone(),
                package.name.as_str(),
                package.test,
            )
        };
        Some((owner, move |candidate| {
            self.file_packages.get(&candidate).is_some_and(|package| {
                package.directory == directory
                    && package.name == name
                    && (allow_test || !package.test)
            })
        }))
    }
}
