//! Package and import lookup for declarations in tracked Java and Kotlin files.
use super::{Family, INITIALIZER_TYPE, RECEIVER_TYPE};
use crate::imports::Import;
use rusqlite::Connection;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub(crate) fn supports(family: Family) -> bool {
    matches!(family, Family::Java | Family::Kotlin | Family::Groovy)
}

pub(crate) fn typed(inference: Option<&str>) -> bool {
    matches!(inference, Some(RECEIVER_TYPE | INITIALIZER_TYPE))
}

#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub file: i64,
    pub caller: &'a str,
}

struct File {
    package: String,
    family: Family,
    imports: HashMap<String, Option<String>>,
    wildcards: HashSet<String>,
}

struct Class<T> {
    file: i64,
    qualified: String,
    target: T,
    constructible: bool,
}

#[derive(Clone, Copy)]
enum Visibility {
    Private,
    Package,
    Public,
}

impl Visibility {
    fn of(signature: &str, family: Family) -> Self {
        // Visibility modifiers precede the declaration. Exclude initializer
        // and body text from the scan.
        let header = signature.split(['=', '{', '(']).next().unwrap_or_default();
        if header.split_whitespace().any(|word| word == "private") {
            Self::Private
        } else if family == Family::Java && !header.split_whitespace().any(|word| word == "public")
        {
            Self::Package
        } else {
            Self::Public
        }
    }
}

struct Member<T> {
    target: T,
    visibility: Visibility,
}

type Members<T> = HashMap<(i64, String), Option<Member<T>>>;

pub(crate) struct Index<T> {
    files: HashMap<i64, File>,
    classes: HashMap<String, Option<Class<T>>>,
    methods: Members<T>,
    fields: Members<T>,
    functions: HashSet<String>,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self {
            files: HashMap::new(),
            classes: HashMap::new(),
            methods: HashMap::new(),
            fields: HashMap::new(),
            functions: HashSet::new(),
        }
    }
}

fn dotted(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

fn insert<K: Eq + std::hash::Hash, V>(index: &mut HashMap<K, Option<V>>, key: K, value: V) {
    index
        .entry(key)
        .and_modify(|slot| *slot = None)
        .or_insert(Some(value));
}

impl<T: Copy> Index<T> {
    pub(crate) fn add_file(&mut self, file: i64, package: &str, family: Family) {
        self.files.insert(
            file,
            File {
                family,
                package: package.into(),
                imports: HashMap::new(),
                wildcards: HashSet::new(),
            },
        );
    }

    pub(crate) fn add_import(&mut self, file: i64, binding: &Import) {
        let Some(source) = self.files.get_mut(&file) else {
            return;
        };
        if binding.local == "*" {
            source.wildcards.insert(binding.module.clone());
        } else {
            let target = dotted(&binding.module, &binding.original);
            source
                .imports
                .entry(binding.local.clone())
                .and_modify(|slot| {
                    if slot.as_ref() != Some(&target) {
                        *slot = None;
                    }
                })
                .or_insert(Some(target));
        }
    }

    pub(crate) fn add(
        &mut self,
        file: i64,
        kind: &str,
        qualified: &str,
        signature: &str,
        target: T,
    ) {
        let Some(source) = self.files.get(&file) else {
            return;
        };
        match kind {
            "type" | "interface" | "enum" | "object" => insert(
                &mut self.classes,
                dotted(&source.package, &qualified.replace("::", ".")),
                Class {
                    file,
                    qualified: qualified.into(),
                    target,
                    constructible: kind == "type",
                },
            ),
            "function" | "field" => {
                if kind == "function" {
                    self.functions
                        .insert(dotted(&source.package, &qualified.replace("::", ".")));
                }
                let catalog = if kind == "function" {
                    &mut self.methods
                } else {
                    &mut self.fields
                };
                insert(
                    catalog,
                    (file, qualified.into()),
                    Member {
                        target,
                        visibility: Visibility::of(signature, source.family),
                    },
                );
            }
            _ => {}
        }
    }

    fn class_key(&self, scope: Scope<'_>, name: &str) -> Option<String> {
        let source = self.files.get(&scope.file)?;
        if name.is_empty() {
            return None;
        }
        let name = name.replace("::", ".");
        let mut owner = scope.caller.rsplit_once("::").map(|(owner, _)| owner);
        while let Some(qualified) = owner {
            let owner_name = qualified.replace("::", ".");
            let nested = dotted(&source.package, &dotted(&owner_name, &name));
            if self.classes.contains_key(&nested) {
                return Some(nested);
            }
            let enclosing = dotted(&source.package, &owner_name);
            if owner_name.rsplit('.').next() == Some(name.as_str())
                && self
                    .classes
                    .get(&enclosing)
                    .and_then(Option::as_ref)
                    .is_some_and(|class| class.file == scope.file)
            {
                return Some(enclosing);
            }
            owner = qualified.rsplit_once("::").map(|(owner, _)| owner);
        }
        let (root, tail) = name
            .split_once('.')
            .map_or((name.as_str(), ""), |(root, tail)| (root, tail));
        if let Some(binding) = source.imports.get(root) {
            let binding = binding.as_deref()?;
            return Some(if tail.is_empty() {
                binding.to_owned()
            } else {
                dotted(binding, tail)
            });
        }
        let local = dotted(&source.package, &name);
        if self.classes.contains_key(&local) {
            return Some(local);
        }
        if !tail.is_empty() && self.classes.contains_key(&name) {
            return Some(name);
        }
        let mut matches = source
            .wildcards
            .iter()
            .map(|package| dotted(package, &name))
            .filter(|candidate| self.classes.contains_key(candidate));
        let candidate = matches.next()?;
        matches.next().is_none().then_some(candidate)
    }

    fn enclosing(&self, scope: Scope<'_>) -> Option<&Class<T>> {
        let source = self.files.get(&scope.file)?;
        let (owner, _) = scope.caller.rsplit_once("::")?;
        let class = self
            .classes
            .get(&dotted(&source.package, &owner.replace("::", ".")))?
            .as_ref()?;
        (class.file == scope.file).then_some(class)
    }

    fn constructor_key(&self, scope: Scope<'_>, name: &str, implicit: bool) -> Option<String> {
        let key = self.class_key(scope, name)?;
        if implicit {
            let source = self.files.get(&scope.file)?;
            if self.functions.contains(&key)
                || self.functions.contains(&dotted(&source.package, name))
            {
                return None;
            }
            if let Some(owner) = self.enclosing(scope) {
                let qualified = owner.qualified.replace("::", ".");
                if self
                    .functions
                    .contains(&dotted(&source.package, &dotted(&qualified, name)))
                {
                    return None;
                }
            }
        }
        Some(key)
    }

    pub(crate) fn constructor(&self, scope: Scope<'_>, name: &str, implicit: bool) -> Option<T> {
        let class = self
            .classes
            .get(&self.constructor_key(scope, name, implicit)?)?
            .as_ref()?;
        class.constructible.then_some(class.target)
    }

    pub(crate) fn member(
        &self,
        scope: Scope<'_>,
        receiver: &str,
        name: &str,
        field: bool,
        inference: Option<&str>,
    ) -> Option<T> {
        let class = if receiver == "this" {
            self.enclosing(scope)?
        } else {
            let key = if inference == Some(INITIALIZER_TYPE) {
                self.constructor_key(scope, receiver, true)?
            } else {
                self.class_key(scope, receiver)?
            };
            let class = self.classes.get(&key)?.as_ref()?;
            if inference == Some(INITIALIZER_TYPE) && !class.constructible {
                return None;
            }
            class
        };
        let catalog = if field { &self.fields } else { &self.methods };
        let target = catalog
            .get(&(class.file, format!("{}::{name}", class.qualified)))?
            .as_ref()?;
        let visible = match target.visibility {
            Visibility::Public => true,
            Visibility::Package => {
                self.files.get(&scope.file)?.package == self.files.get(&class.file)?.package
            }
            Visibility::Private => self.enclosing(scope).is_some_and(|enclosing| {
                enclosing.file == class.file && enclosing.qualified == class.qualified
            }),
        };
        visible.then_some(target.target)
    }
}

impl Index<i64> {
    pub(crate) fn load(db: &Connection, project: &str) -> anyhow::Result<Self> {
        let mut index = Self::default();
        let mut statement = db.prepare(
            "SELECT f.id,f.path,p.package FROM code_file f JOIN code_package p ON f.id=p.file
             WHERE f.project=?",
        )?;
        let mut rows = statement.query([project])?;
        while let Some(row) = rows.next()? {
            if let Some(family) =
                Family::of(Path::new(row.get_ref(1)?.as_str()?)).filter(|f| supports(*f))
            {
                index.add_file(row.get(0)?, row.get_ref(2)?.as_str()?, family);
            }
        }
        if index.files.is_empty() {
            return Ok(index);
        }
        let mut statement = db.prepare(
            "SELECT i.file,i.local,i.module,i.original FROM code_import i
             JOIN code_file f ON f.id=i.file JOIN code_package p ON p.file=f.id WHERE f.project=?",
        )?;
        let mut rows = statement.query([project])?;
        while let Some(row) = rows.next()? {
            let file = row.get(0)?;
            if index.files.contains_key(&file) {
                index.add_import(
                    file,
                    &Import {
                        local: row.get(1)?,
                        module: row.get(2)?,
                        original: row.get(3)?,
                        line: 0,
                    },
                );
            }
        }
        let mut statement = db.prepare(
            "SELECT s.file,s.kind,s.qualified,s.signature,s.id FROM code_symbol s
             JOIN code_file f ON f.id=s.file JOIN code_package p ON p.file=f.id WHERE f.project=?",
        )?;
        let mut rows = statement.query([project])?;
        while let Some(row) = rows.next()? {
            index.add(
                row.get(0)?,
                row.get_ref(1)?.as_str()?,
                row.get_ref(2)?.as_str()?,
                row.get_ref(3)?.as_str()?,
                row.get(4)?,
            );
        }
        Ok(index)
    }
}
