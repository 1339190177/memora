//! R function assignments and unqualified calls within a source file.
use super::walk::{self, Def, Spec};
use super::{Family, col, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::HashSet;
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let hidden = mode.relations().then(|| bindings(root, src));
    walk::extract(
        &Spec {
            family: Family::R,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node, src: &str| call(node, src, hidden.as_ref()?),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    )
}

fn assignment<'a>(node: Node<'a>, src: &str) -> Option<(Node<'a>, Node<'a>)> {
    if node.kind() != "binary_operator" {
        return None;
    }
    let (target, value) = match text(node.child_by_field_name("operator")?, src) {
        "<-" | "=" | "<<-" => ("lhs", "rhs"),
        "->" | "->>" => ("rhs", "lhs"),
        _ => return None,
    };
    let id = node.child_by_field_name(target)?;
    (id.kind() == "identifier").then_some((id, node.child_by_field_name(value)?))
}

fn is_function(mut value: Node) -> bool {
    while value.kind() == "parenthesized_expression" {
        let Some(inner) = value.child_by_field_name("body") else {
            return false;
        };
        value = inner;
    }
    value.kind() == "function_definition"
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let (name_node, value) = assignment(node, src)?;
    if !is_function(value) || node.parent()?.kind() != "program" {
        return None;
    }
    Some(Def {
        name_node,
        name: text(name_node, src).to_owned(),
        kind: "function",
        owner: None,
    })
}

// Collect once per file. Conservatively suppress calls if another binding
// exists anywhere in the enclosing function, including conditional writes.
fn bindings<'a>(root: Node, src: &'a str) -> HashSet<(usize, &'a str)> {
    let mut hidden = HashSet::new();
    let mut stack = vec![(root, root.id())];
    while let Some((node, mut scope)) = stack.pop() {
        if node.kind() == "function_definition" {
            scope = node.id();
        }
        let bound = match node.kind() {
            "parameter" => node.child_by_field_name("name"),
            "for_statement" => node.child_by_field_name("variable"),
            _ => assignment(node, src).and_then(|(id, value)| {
                (!is_function(value) || node.parent()? != root).then_some(id)
            }),
        };
        if let Some(id) = bound {
            hidden.insert((scope, text(id, src)));
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor).map(|child| (child, scope)));
    }
    hidden
}

fn quotes_arguments(function: Node, src: &str) -> bool {
    let name = match function.kind() {
        "identifier" => text(function, src),
        "namespace_operator"
            if function
                .child_by_field_name("lhs")
                .is_some_and(|pkg| text(pkg, src) == "base") =>
        {
            let Some(name) = function.child_by_field_name("rhs") else {
                return false;
            };
            text(name, src)
        }
        _ => return false,
    };
    matches!(name, "quote" | "substitute" | "expression" | "alist")
}

fn call(node: Node, src: &str, hidden: &HashSet<(usize, &str)>) -> Option<Site> {
    if node.kind() != "call" {
        return None;
    }
    let id = node.child_by_field_name("function")?;
    if id.kind() != "identifier" {
        return None;
    }
    let name = text(id, src);
    let mut outer = node;
    while let Some(parent) = outer.parent() {
        if hidden.contains(&(parent.id(), name)) {
            return None;
        }
        if parent.kind() == "call"
            && let Some(func) = parent.child_by_field_name("function")
            && quotes_arguments(func, src)
        {
            return None;
        }
        outer = parent;
    }
    site(name, "", line(id), col(id))
}
