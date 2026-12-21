//! Qualified symbol lookup shared by the working and revision graphs.
use super::{Family, beam, csharp, dart, haskell, julia, perl, scala, swift, zig};
use crate::imports::Import;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(crate) fn supports(family: Family) -> bool {
    matches!(
        family,
        Family::CSharp
            | Family::Php
            | Family::Ruby
            | Family::Lua
            | Family::Clojure
            | Family::ClojureScript
            | Family::R
            | Family::Haskell
            | Family::Elixir
            | Family::Erlang
            | Family::Ocaml
            | Family::Perl
            | Family::Julia
            | Family::FSharp
            | Family::Swift
            | Family::Scala
            | Family::Dart
            | Family::Zig
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub(crate) family: Family,
    pub(crate) file: i64,
    pub(crate) path: &'a Path,
}

#[derive(Eq, Hash, PartialEq)]
enum Visibility {
    Project,
    File(i64),
    SwiftTarget(PathBuf),
    Module(PathBuf),
    ExportedModule(PathBuf),
}

#[derive(Eq, Hash, PartialEq)]
struct Key {
    family: Family,
    visibility: Visibility,
    is_type: bool,
    name: String,
}

pub(crate) struct Index<T> {
    symbols: HashMap<Key, Option<T>>,
    dart_imports: dart::Imports,
    beam: beam::Index<T>,
    haskell_modules: haskell::Modules,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self {
            symbols: HashMap::new(),
            dart_imports: dart::Imports::default(),
            beam: beam::Index::default(),
            haskell_modules: haskell::Modules::default(),
        }
    }
}

impl<T: Copy> Index<T> {
    pub(crate) fn add_import(&mut self, source: &Path, import: &Import) {
        match Family::of(source) {
            Some(Family::Dart) => self.dart_imports.add(source, import),
            Some(Family::Haskell) => self.haskell_modules.add_import(source, import),
            _ => {}
        }
    }

    pub(crate) fn load_imports(
        &mut self,
        db: &rusqlite::Connection,
        project: &str,
    ) -> rusqlite::Result<()> {
        let mut statement = db.prepare(
            "SELECT f.path,i.module,i.original,i.local,i.line FROM code_import i
             JOIN code_file f ON f.id=i.file
             WHERE f.project=? AND (f.path LIKE '%.dart' OR f.path LIKE '%.hs')",
        )?;
        let mut rows = statement.query([project])?;
        while let Some(row) = rows.next()? {
            self.add_import(
                Path::new(row.get_ref(0)?.as_str()?),
                &Import {
                    module: row.get(1)?,
                    original: row.get(2)?,
                    local: row.get(3)?,
                    line: row.get::<_, i64>(4)? as usize,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn add(
        &mut self,
        scope: Scope<'_>,
        kind: &str,
        qualified: &str,
        signature: &str,
        target: T,
    ) {
        if beam::supports(scope.family) {
            self.beam
                .add(scope.family, scope.file, kind, qualified, signature, target);
            return;
        }
        if scope.family == Family::Haskell && kind == "module" {
            self.haskell_modules
                .add_module(scope.file, qualified, signature);
            return;
        }
        let constructor;
        let qualified = if kind == "constructor" && scope.family == Family::Dart {
            constructor = dart::constructor_key(qualified);
            &constructor
        } else {
            qualified
        };
        let (is_type, target) = match kind {
            "function" | "macro" | "constructor" => (false, Some(target)),
            "type" | "interface" | "enum" | "alias" | "object" => (true, Some(target)),
            // A property can shadow a function, even from an extension in another file.
            "field" if scope.family == Family::Swift => (false, None),
            "field" | "property" | "variable" if scope.family == Family::Dart => (false, None),
            "variable" if matches!(scope.family, Family::Ocaml | Family::FSharp) => (false, None),
            _ => return,
        };
        if scope.family == Family::Zig && zig::is_public(signature) {
            self.insert(
                Key {
                    family: scope.family,
                    visibility: Visibility::ExportedModule(scope.path.to_owned()),
                    is_type,
                    name: qualified.to_owned(),
                },
                target,
            );
        }
        self.insert(key(scope, is_type, qualified), target);
    }

    fn insert(&mut self, key: Key, target: Option<T>) {
        self.symbols
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(target);
    }

    pub(crate) fn resolve_call(
        &self,
        scope: Scope<'_>,
        caller: &str,
        receiver: &str,
        name: &str,
        construct: bool,
        inference: Option<&str>,
    ) -> Option<T> {
        if scope.family == Family::Haskell
            && !construct
            && inference == Some(haskell::QUALIFIED_IMPORT)
        {
            let file = self
                .haskell_modules
                .imported_file(scope.path, scope.file, receiver, name)?;
            return self
                .symbols
                .get(&key(Scope { file, ..scope }, false, name))
                .copied()
                .flatten();
        }
        // Julia's lexical analysis supplies a method signature when arity
        // selects one candidate. The site still carries its source name.
        let name = if scope.family == Family::Julia && !construct {
            julia::method_key(inference?)?
        } else {
            name
        };
        self.resolve(scope, caller, receiver, name, construct)
    }

    pub(crate) fn resolve(
        &self,
        scope: Scope<'_>,
        caller: &str,
        receiver: &str,
        name: &str,
        is_type: bool,
    ) -> Option<T> {
        if beam::supports(scope.family) {
            return (!is_type)
                .then(|| {
                    self.beam
                        .resolve(scope.family, scope.file, caller, receiver, name)
                })
                .flatten();
        }
        let lookup =
            |qualified: &str, is_type| self.symbols.get(&key(scope, is_type, qualified)).copied();
        match scope.family {
            Family::Julia => lookup(&in_scope(receiver, name), is_type).flatten(),
            Family::CSharp => csharp::resolve_target(caller, receiver, name, is_type, lookup),
            Family::Php => {
                if receiver == "*" {
                    return None;
                }
                // The lookup hint marks a bare PHP function name. The
                // global function is visible only when the local name is absent.
                let fallback = receiver
                    .strip_suffix('?')
                    .filter(|scope| scope.ends_with('\\'));
                let scope = fallback.unwrap_or(receiver);
                let qualified = if scope.ends_with('\\') {
                    format!("{scope}{name}")
                } else {
                    in_scope(scope, name)
                };
                match lookup(&qualified, is_type) {
                    Some(target) => target,
                    None if !is_type && fallback.is_some() => lookup(name, false).flatten(),
                    None => None,
                }
            }
            Family::Ruby | Family::Lua | Family::Clojure | Family::ClojureScript | Family::R => {
                lookup(&in_scope(receiver, name), is_type).flatten()
            }
            Family::Haskell if receiver.is_empty() => lookup(name, is_type).flatten(),
            Family::Ocaml => {
                let caller_scope = caller.rsplit_once("::").map_or("", |(owner, _)| owner);
                lookup_lexical(caller_scope, &in_scope(receiver, name), |path| {
                    lookup(path, is_type)
                })
                .flatten()
            }
            Family::Perl if !is_type => {
                perl::resolve_call(receiver, name, |qualified| lookup(qualified, false))
            }
            Family::Swift => swift::resolve_target(caller, receiver, name, is_type, lookup),
            Family::Scala => scala::resolve_target(caller, receiver, name, is_type, lookup),
            Family::FSharp => {
                if let Some(absolute) = receiver.strip_prefix("::") {
                    return lookup(&in_scope(absolute, name), is_type).flatten();
                }
                let caller_scope = caller.rsplit_once("::").map_or("", |(owner, _)| owner);
                lookup_lexical(caller_scope, &in_scope(receiver, name), |path| {
                    lookup(path, is_type)
                })
                .flatten()
            }
            Family::Zig => zig::resolve_target(
                scope.path,
                caller,
                receiver,
                name,
                is_type,
                lookup,
                |path, name, is_type| {
                    self.symbols
                        .get(&Key {
                            family: Family::Zig,
                            visibility: Visibility::ExportedModule(path.to_owned()),
                            is_type,
                            name: name.to_owned(),
                        })
                        .copied()
                        .flatten()
                },
            ),
            Family::Dart => self.dart_imports.resolve(
                scope.path,
                caller,
                receiver,
                name,
                is_type,
                |path, name, is_type| {
                    self.symbols
                        .get(&key(
                            Scope {
                                family: Family::Dart,
                                file: 0,
                                path,
                            },
                            is_type,
                            name,
                        ))
                        .copied()
                },
            ),
            _ => None,
        }
    }
}

fn key(scope: Scope<'_>, is_type: bool, qualified: &str) -> Key {
    let family = scope.family;
    Key {
        family,
        visibility: match family {
            Family::Lua
            | Family::Ruby
            | Family::Clojure
            | Family::ClojureScript
            | Family::R
            | Family::Haskell
            | Family::Ocaml
            | Family::Julia
            | Family::FSharp => Visibility::File(scope.file),
            Family::Swift => {
                Visibility::SwiftTarget(swift::target_directory(scope.path).to_owned())
            }
            Family::Dart | Family::Zig => Visibility::Module(scope.path.to_owned()),
            _ => Visibility::Project,
        },
        is_type,
        name: if family == Family::Php {
            qualified.to_ascii_lowercase()
        } else {
            qualified.to_owned()
        },
    }
}

pub(super) fn in_scope(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

/// Distinguish an absent declaration from a binding that must stop lookup.
pub(super) fn lookup_lexical<T>(
    mut scope: &str,
    name: &str,
    lookup: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    while !scope.is_empty() {
        if let Some(found) = lookup(&in_scope(scope, name)) {
            return Some(found);
        }
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
    lookup(name)
}
