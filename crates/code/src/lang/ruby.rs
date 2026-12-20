//! Ruby definitions and statically visible dispatch.
use super::qualified::in_scope;
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract(
        &Spec {
            family: Family::Ruby,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call,
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let name = node.child_by_field_name("name")?;
    let (kind, name_node, owner) = match node.kind() {
        "class" | "module" => {
            let kind = if node.kind() == "class" {
                "type"
            } else {
                "module"
            };
            if name.kind() == "scope_resolution" {
                let (name, owner) = constant(name, src)?;
                (kind, name, Some(owner.trim_start_matches("::").to_owned()))
            } else {
                (kind, name, None)
            }
        }
        "method" => ("function", name, None),
        "singleton_method" => {
            let receiver = node.child_by_field_name("object")?;
            if receiver.kind() != "self" {
                return None;
            }
            let (_, owner) = enclosing_type(node, src)?;
            ("function", name, Some(in_scope(&owner, "self")))
        }
        _ => return None,
    };
    Some(Def {
        kind,
        name_node,
        name: text(name_node, src).to_owned(),
        owner,
    })
}

pub(super) fn valid_name(name: &str) -> bool {
    ident_ok(name.trim_end_matches(['?', '!', '='])) && name.len() <= 180
}

fn constant<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, &'a str)> {
    match node.kind() {
        "constant" => Some((node, "")),
        "scope_resolution" => {
            let name = node.child_by_field_name("name")?;
            let Some(scope) = field(node, "scope", src) else {
                return Some((name, "::"));
            };
            let path = scope.trim_start_matches("::");
            path.split("::").all(ident_ok).then_some((name, path))
        }
        _ => None,
    }
}

fn enclosing_type<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let mut current = node.parent();
    let mut scopes = Vec::new();
    while let Some(parent) = current {
        if matches!(parent.kind(), "class" | "module") {
            let name = parent.child_by_field_name("name")?;
            let (id, owner) = constant(name, src)?;
            scopes.push((
                parent,
                in_scope(owner.trim_start_matches("::"), text(id, src)),
            ));
            if name.kind() == "scope_resolution" {
                break;
            }
        }
        current = parent.parent();
    }
    let (owner, _) = scopes.first()?;
    Some((
        *owner,
        scopes
            .iter()
            .rev()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>()
            .join("::"),
    ))
}

pub(super) fn constructor<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, &'a str)> {
    if node.kind() != "call" || field(node, "method", src)? != "new" {
        return None;
    }
    constant(node.child_by_field_name("receiver")?, src)
}

fn resolve_constant(name: Node, prefix: &str, at: Node, src: &str) -> String {
    let name = text(name, src);
    // For an unqualified constant, keep the surrounding namespace. An
    // explicit path gets its spelled qualification.
    if prefix.is_empty()
        && let Some((owner, scope)) = enclosing_type(at, src)
    {
        if field(owner, "name", src) == Some(name) {
            return scope;
        }
        return in_scope(&scope, name);
    }
    in_scope(prefix.trim_start_matches("::"), name)
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() != "call" {
        return None;
    }
    let method = node.child_by_field_name("method")?;
    let name = text(method, src);
    if !valid_name(name) || matches!(name, "super" | "yield") {
        return None;
    }
    if let Some((class, prefix)) = constructor(node, src) {
        let target = resolve_constant(class, prefix, node, src);
        let (scope, class_name) = target.rsplit_once("::").unwrap_or(("", &target));
        return site(class_name, scope, line(method), col(method));
    }
    let mut enclosing = node.parent();
    let function = loop {
        let parent = enclosing?;
        if matches!(parent.kind(), "method" | "singleton_method") {
            break parent;
        }
        if matches!(
            parent.kind(),
            "class" | "module" | "lambda" | "singleton_class"
        ) {
            return None;
        }
        enclosing = parent.parent();
    };
    let implicit = || {
        let (_, owner) = enclosing_type(function, src)?;
        Some(if function.kind() == "singleton_method" {
            in_scope(&owner, "self")
        } else {
            owner
        })
    };
    let receiver = match node.child_by_field_name("receiver") {
        None => implicit().unwrap_or_default(),
        Some(receiver) if receiver.kind() == "self" => implicit()?,
        Some(receiver) if matches!(receiver.kind(), "constant" | "scope_resolution") => {
            let (class, prefix) = constant(receiver, src)?;
            in_scope(&resolve_constant(class, prefix, node, src), "self")
        }
        Some(receiver) if receiver.kind() == "call" => {
            let (class, prefix) = constructor(receiver, src)?;
            resolve_constant(class, prefix, node, src)
        }
        Some(receiver) if receiver.kind() == "identifier" => {
            local_receiver(receiver, function, src)?
        }
        _ => return None,
    };
    site(name, &receiver, line(method), col(method))
}

fn local_receiver(receiver: Node, function: Node, src: &str) -> Option<String> {
    let name = text(receiver, src);
    let body = function.child_by_field_name("body")?;
    if body.kind() != "body_statement" {
        return None;
    }
    let mut statement = receiver;
    while statement.parent()? != body {
        statement = statement.parent()?;
        if matches!(
            statement.kind(),
            "block"
                | "do_block"
                | "lambda"
                | "body_statement"
                | "if"
                | "elsif"
                | "else"
                | "unless"
                | "if_modifier"
                | "unless_modifier"
                | "case"
                | "case_match"
                | "when"
                | "in_clause"
                | "while"
                | "until"
                | "for"
                | "while_modifier"
                | "until_modifier"
                | "begin"
                | "rescue"
                | "rescue_modifier"
                | "ensure"
        ) {
            return None;
        }
    }
    if src[statement.start_byte()..receiver.start_byte()].contains(name) {
        return None;
    }
    // Restrict inference to a direct assignment in the function's body.
    // Intervening mentions can rebind the variable through Ruby control flow.
    let mut previous = statement.prev_named_sibling();
    while let Some(prior) = previous {
        if prior.kind() == "assignment" && field(prior, "left", src) == Some(name) {
            let value = prior.child_by_field_name("right")?;
            let (class, prefix) = constructor(value, src)?;
            return Some(resolve_constant(class, prefix, value, src));
        }
        if text(prior, src).contains(name) {
            return None;
        }
        previous = prior.prev_named_sibling();
    }
    None
}
