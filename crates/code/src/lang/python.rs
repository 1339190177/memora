//! Resolve constructor-shaped calls using tracked Python declarations and imports.
use crate::resolve::Binding;
use std::collections::HashMap;
use tree_sitter::Node;

pub(crate) fn constructor_candidate(mut node: Node<'_>) -> bool {
    // These scopes have their own bindings and execution context.
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "lambda"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => return false,
            "function_definition" | "class_definition" => {
                return parent.child_by_field_name("body") == Some(node);
            }
            "module" => return true,
            _ => node = parent,
        }
    }
    false
}

#[derive(Clone, Copy)]
enum Declaration<T> {
    Class { target: T, line: usize },
    Function,
    Ambiguous,
}

pub(crate) struct Classes<T>(HashMap<i64, HashMap<String, Declaration<T>>>);

pub(crate) struct Scope<'a> {
    pub file: i64,
    pub caller: &'a str,
    pub line: usize,
}

impl<T> Default for Classes<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Copy> Classes<T> {
    pub(crate) fn add(&mut self, file: i64, kind: &str, qualified: &str, target: T, line: usize) {
        let declaration = match kind {
            "type" => Declaration::Class { target, line },
            "function" => Declaration::Function,
            _ => return,
        };
        self.0
            .entry(file)
            .or_default()
            .entry(qualified.into())
            .and_modify(|slot| *slot = Declaration::Ambiguous)
            .or_insert(declaration);
    }

    fn class_path<'a>(
        &self,
        file: i64,
        mut qualified: String,
        members: impl IntoIterator<Item = &'a str>,
    ) -> Option<T> {
        let symbols = self.0.get(&file)?;
        let Declaration::Class { mut target, .. } = *symbols.get(&qualified)? else {
            return None;
        };
        for member in members {
            qualified.push_str("::");
            qualified.push_str(member);
            let Declaration::Class { target: nested, .. } = *symbols.get(&qualified)? else {
                return None;
            };
            target = nested;
        }
        Some(target)
    }

    pub(crate) fn constructor<'a>(
        &self,
        scope: Scope<'_>,
        receiver: &str,
        name: &str,
        import: impl Fn(&str) -> Option<Option<&'a Binding>>,
    ) -> Option<(T, bool)> {
        let Scope { file, caller, line } = scope;
        let local = self.0.get(&file);
        let mut parts = receiver.split('.').filter(|part| !part.is_empty());
        let root = parts.next().unwrap_or(name);
        let members = parts.chain((!receiver.is_empty()).then_some(name));

        // A function can close over other functions. Class bodies define a
        // separate namespace, which is invisible to methods by bare name.
        let mut scope = Some(caller);
        while let Some(owner) = scope {
            if owner == caller
                || matches!(
                    local.and_then(|symbols| symbols.get(owner)),
                    Some(Declaration::Function)
                )
            {
                let key = format!("{owner}::{root}");
                if let Some(declaration) = local.and_then(|symbols| symbols.get(&key)) {
                    return match declaration {
                        Declaration::Class { line: declared, .. }
                            if owner != caller || *declared < line =>
                        {
                            self.class_path(file, key, members)
                                .map(|target| (target, false))
                        }
                        _ => None,
                    };
                }
            }
            scope = owner.rsplit_once("::").map(|(parent, _)| parent);
        }

        // A dotted Python import binds its path, so use the longest import
        // prefix. A named binding may also lead to a nested class.
        let mut prefix = if receiver.is_empty() { name } else { receiver };
        loop {
            if let Some(binding) = import(prefix) {
                if local.is_some_and(|symbols| symbols.contains_key(root)) {
                    return None;
                }
                let binding = binding?;
                let tail = receiver
                    .strip_prefix(prefix)
                    .and_then(|suffix| suffix.strip_prefix('.'));
                let mut members = tail
                    .into_iter()
                    .flat_map(|path| path.split('.'))
                    .chain((!receiver.is_empty()).then_some(name));
                let root = if binding.original == "*" {
                    members.next()?
                } else {
                    &binding.original
                };
                return self
                    .class_path(binding.file, root.to_owned(), members)
                    .map(|target| (target, true));
            }
            let Some((parent, _)) = prefix.rsplit_once('.') else {
                break;
            };
            prefix = parent;
        }

        self.class_path(file, root.to_owned(), members)
            .map(|target| (target, false))
    }
}
