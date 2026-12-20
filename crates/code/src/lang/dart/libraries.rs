//! Dart import selection, visibility, and declaration lookup.
use super::child_kind;
use super::{CREATED, SELECT, field, in_scope, text, walk};
use crate::imports::Import;
use crate::lang::qualified::lookup_lexical;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

pub(super) fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    for directive in root.named_children(&mut root.walk()) {
        let Some(node) = child_kind(directive, "library_import")
            .and_then(|import| child_kind(import, "import_specification"))
        else {
            continue;
        };
        let Some(uri_node) = node.child_by_field_name("uri") else {
            continue;
        };
        let uri = if uri_node.kind() == "configurable_uri" {
            child_kind(uri_node, "uri")
        } else {
            Some(uri_node)
        };
        let Some(uri) = uri else {
            continue;
        };
        let raw = text(uri, src);
        let Some(uri) = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        else {
            continue;
        };
        if uri.contains(['\\', '$', '\'', '"']) {
            continue;
        }
        let alias = field(node, "alias", src).unwrap_or("*");
        if uri_node.named_child_count() > 1 {
            walk::bind_import(&mut imports, node, uri, "?", alias);
            continue;
        }
        let mut allowed: Option<BTreeSet<&str>> = None;
        let mut hidden = BTreeSet::new();
        for selection in node
            .named_children(&mut node.walk())
            .filter(|node| node.kind() == "combinator")
        {
            let show = selection
                .child(0)
                .is_some_and(|token| token.kind() == "show");
            let names = selection
                .named_children(&mut selection.walk())
                .filter(|item| item.kind() == "identifier")
                .map(|item| text(item, src))
                .collect::<BTreeSet<_>>();
            if show {
                if let Some(allowed) = &mut allowed {
                    allowed.retain(|name| names.contains(name));
                } else {
                    allowed = Some(names);
                }
            } else {
                hidden.extend(names);
            }
        }
        if let Some(mut allowed) = allowed {
            allowed.retain(|name| !hidden.contains(name));
            if allowed.is_empty() {
                walk::bind_import(&mut imports, node, uri, "!", alias);
            }
            for name in allowed {
                walk::bind_import(&mut imports, node, uri, name, alias);
            }
        } else {
            walk::bind_import(&mut imports, node, uri, "*", alias);
            for name in hidden {
                walk::bind_import(&mut imports, node, uri, &format!("!{name}"), alias);
            }
        }
    }
    imports
}

pub(in crate::lang) fn constructor_key(qualified: &str) -> String {
    format!("@constructor:{qualified}")
}

#[derive(Default)]
pub(in crate::lang) struct Imports(HashMap<PathBuf, HashMap<(String, String, usize), Selection>>);

#[derive(Default)]
struct Selection {
    names: HashSet<String>,
    hidden: HashSet<String>,
    wildcard: bool,
}

impl Imports {
    pub(in crate::lang) fn add(&mut self, path: &Path, import: &Import) {
        let selection = self
            .0
            .entry(path.to_owned())
            .or_default()
            .entry((import.local.clone(), import.module.clone(), import.line))
            .or_default();
        match import.original.as_str() {
            "*" => selection.wildcard = true,
            "?" | "!" => {}
            hidden if hidden.starts_with('!') => {
                selection.hidden.insert(hidden[1..].to_owned());
            }
            name => {
                selection.names.insert(name.to_owned());
            }
        }
    }

    fn has_prefix(&self, path: &Path, prefix: &str) -> bool {
        self.0
            .get(path)
            .is_some_and(|imports| imports.keys().any(|(alias, _, _)| alias == prefix))
    }

    fn visible<T>(
        &self,
        path: &Path,
        prefix: Option<&str>,
        name: &str,
        type_name: bool,
        lookup: &impl Fn(&Path, &str, bool) -> Option<Option<T>>,
    ) -> Option<(PathBuf, T)> {
        if prefix.is_none() {
            if let Some(local) = lookup(path, name, type_name) {
                return local.map(|target| (path.to_owned(), target));
            }
            if lookup(path, name, !type_name).is_some() {
                return None;
            }
        }
        if name.starts_with('_') {
            return None;
        }
        let mut found = None;
        for ((alias, uri, _), selection) in self.0.get(path)? {
            if alias != prefix.unwrap_or("*")
                || selection.hidden.contains(name)
                || !selection.wildcard && !selection.names.contains(name)
            {
                continue;
            }
            let Some(target_path) = crate::resolve::dart_import(path, uri) else {
                continue;
            };
            let target = lookup(&target_path, name, type_name);
            if target.is_some() || lookup(&target_path, name, !type_name).is_some() {
                if found
                    .as_ref()
                    .is_some_and(|(prior, _)| prior != &target_path)
                {
                    return None;
                }
                found = Some((target_path, target.flatten()));
            }
        }
        found.and_then(|(path, target)| target.map(|target| (path, target)))
    }

    fn construct<T>(
        &self,
        path: &Path,
        invocation: &str,
        lookup: &impl Fn(&Path, &str, bool) -> Option<Option<T>>,
    ) -> Option<(PathBuf, String, T)> {
        let mut parts = invocation.split("::").peekable();
        let first = parts.next()?;
        let (prefix, class) = if parts.peek().is_some() && self.has_prefix(path, first) {
            (Some(first), parts.next()?)
        } else {
            (None, first)
        };
        let (library, ty) = self.visible(path, prefix, class, true, lookup)?;
        if let Some(constructor) = parts.next()
            && (parts.next().is_some()
                || constructor.starts_with('_') && library != path
                || constructor != "new"
                    && !matches!(
                        lookup(
                            &library,
                            &constructor_key(&in_scope(class, constructor)),
                            false
                        ),
                        Some(Some(_))
                    ))
        {
            return None;
        }
        Some((library, class.to_owned(), ty))
    }

    pub(in crate::lang) fn resolve<T>(
        &self,
        path: &Path,
        caller: &str,
        receiver: &str,
        name: &str,
        is_type: bool,
        lookup: impl Fn(&Path, &str, bool) -> Option<Option<T>>,
    ) -> Option<T> {
        let local = |qualified: &str| lookup(path, qualified, false);
        if is_type {
            if let Some(owner) = receiver.strip_prefix(SELECT) {
                return self
                    .construct(path, &in_scope(owner, name), &lookup)
                    .map(|(_, _, target)| target);
            }
            if receiver.is_empty() && lookup_lexical(caller, name, local).is_some() {
                return None;
            }
            return self
                .visible(
                    path,
                    (!receiver.is_empty()).then_some(receiver),
                    name,
                    true,
                    &lookup,
                )
                .map(|(_, target)| target);
        }
        if receiver.is_empty() {
            if let Some(found) = lookup_lexical(caller, name, local) {
                return found;
            }
            return self
                .visible(path, None, name, false, &lookup)
                .map(|(_, target)| target);
        }
        if receiver == "this" {
            let mut scope = caller;
            while let Some((owner, _)) = scope.rsplit_once("::") {
                if let Some(owner_target) = lookup(path, owner, true) {
                    return owner_target.and_then(|_| local(&in_scope(owner, name)).flatten());
                }
                scope = owner;
            }
            return None;
        }
        let owner = if let Some(invoked) = receiver.strip_prefix(CREATED) {
            self.construct(path, invoked, &lookup)
                .map(|(library, class, _)| (library, class))
        } else {
            let owner = if let Some(owner) = receiver.strip_prefix(SELECT) {
                if self.has_prefix(path, owner) {
                    return self
                        .visible(path, Some(owner), name, false, &lookup)
                        .map(|(_, target)| target);
                }
                owner
            } else {
                receiver
            };
            let (prefix, class) = owner
                .split_once("::")
                .map_or((None, owner), |(prefix, class)| (Some(prefix), class));
            self.visible(path, prefix, class, true, &lookup)
                .map(|(library, _)| (library, class.to_owned()))
        };
        let (library, class) = owner?;
        if name.starts_with('_') && library != path {
            return None;
        }
        lookup(&library, &in_scope(&class, name), false).flatten()
    }
}
