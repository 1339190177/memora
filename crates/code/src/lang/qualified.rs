//! Project-wide symbol lookup for languages with qualified lexical targets.
use super::{Family, csharp};
use std::collections::HashMap;

pub(crate) fn supports(family: Family) -> bool {
    matches!(family, Family::CSharp | Family::Php)
}

pub(crate) struct Index<T>(HashMap<(Family, bool, String), Option<T>>);

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Copy> Index<T> {
    pub(crate) fn add(&mut self, family: Family, kind: &str, qualified: &str, target: T) {
        let is_type = match kind {
            "function" | "macro" => false,
            "type" | "interface" | "enum" | "alias" => true,
            _ => return,
        };
        self.0
            .entry((family, is_type, key(family, qualified)))
            .and_modify(|slot| *slot = None)
            .or_insert(Some(target));
    }

    pub(crate) fn resolve(
        &self,
        family: Family,
        caller: &str,
        receiver: &str,
        name: &str,
        is_type: bool,
    ) -> Option<T> {
        let lookup = |qualified: &str, is_type| {
            self.0
                .get(&(family, is_type, key(family, qualified)))
                .copied()
        };
        match family {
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
            _ => None,
        }
    }
}

fn key(family: Family, qualified: &str) -> String {
    if family == Family::Php {
        qualified.to_ascii_lowercase()
    } else {
        qualified.to_owned()
    }
}

pub(super) fn in_scope(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}
