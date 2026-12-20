//! Qualified symbol lookup shared by the working and revision graphs.
use super::{Family, csharp, scala, swift};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(crate) fn supports(family: Family) -> bool {
    matches!(
        family,
        Family::CSharp | Family::Php | Family::Ruby | Family::Lua | Family::Swift | Family::Scala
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
}

#[derive(Eq, Hash, PartialEq)]
struct Key {
    family: Family,
    visibility: Visibility,
    is_type: bool,
    name: String,
}

pub(crate) struct Index<T>(HashMap<Key, Option<T>>);

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Copy> Index<T> {
    pub(crate) fn add(&mut self, scope: Scope<'_>, kind: &str, qualified: &str, target: T) {
        let (is_type, target) = match kind {
            "function" | "macro" => (false, Some(target)),
            "type" | "interface" | "enum" | "alias" | "object" => (true, Some(target)),
            // A property can shadow a function, even from an extension in another file.
            "field" if scope.family == Family::Swift => (false, None),
            _ => return,
        };
        self.0
            .entry(key(scope, is_type, qualified))
            .and_modify(|slot| *slot = None)
            .or_insert(target);
    }

    pub(crate) fn resolve(
        &self,
        scope: Scope<'_>,
        caller: &str,
        receiver: &str,
        name: &str,
        is_type: bool,
    ) -> Option<T> {
        let lookup =
            |qualified: &str, is_type| self.0.get(&key(scope, is_type, qualified)).copied();
        match scope.family {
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
            Family::Ruby | Family::Lua => lookup(&in_scope(receiver, name), is_type).flatten(),
            Family::Swift => swift::resolve_target(caller, receiver, name, is_type, lookup),
            Family::Scala => scala::resolve_target(caller, receiver, name, is_type, lookup),
            _ => None,
        }
    }
}

fn key(scope: Scope<'_>, is_type: bool, qualified: &str) -> Key {
    let family = scope.family;
    Key {
        family,
        visibility: match family {
            Family::Lua | Family::Ruby => Visibility::File(scope.file),
            Family::Swift => {
                Visibility::SwiftTarget(swift::target_directory(scope.path).to_owned())
            }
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
