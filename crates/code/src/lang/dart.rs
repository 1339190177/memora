//! Dart library declarations and statically identifiable invocation targets.
use super::qualified::in_scope;
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use tree_sitter::Node;

mod libraries;
pub(super) use libraries::{Imports, constructor_key};

pub(super) const IMPLICIT: &str = "dart_invocation";
pub(super) const EXPLICIT: &str = "dart_constructor";
const SELECT: &str = "@select:";
const CREATED: &str = "@created:";

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract(
        &Spec {
            family: Family::Dart,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call,
            imports: libraries::imports,
        },
        root,
        src,
        mode,
    )
}

fn child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    node.named_children(&mut node.walk())
        .find(|child| child.kind() == kind)
}

fn wrapper_signature(mut node: Node) -> Option<Node> {
    if let Some(signature) = node.child_by_field_name("signature") {
        node = signature;
    }
    if matches!(
        node.kind(),
        "method_signature" | "member_declaration" | "local_function_declaration" | "declaration"
    ) {
        if node.kind() == "member_declaration" {
            node = child_kind(node, "declaration")?;
        }
        node = node
            .named_children(&mut node.walk())
            .find(|child| is_signature(*child))?;
    }
    is_signature(node).then_some(node)
}

fn is_signature(node: Node) -> bool {
    matches!(
        node.kind(),
        "function_signature"
            | "getter_signature"
            | "setter_signature"
            | "constructor_signature"
            | "constant_constructor_signature"
            | "factory_constructor_signature"
            | "redirecting_factory_constructor_signature"
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let (kind, name_node) = match node.kind() {
        "class_declaration"
        | "mixin_declaration"
        | "extension_declaration"
        | "extension_type_declaration" => ("type", node.child_by_field_name("name")?),
        "enum_declaration" => ("enum", node.child_by_field_name("name")?),
        "function_declaration"
        | "external_function_declaration"
        | "getter_declaration"
        | "setter_declaration"
        | "method_declaration"
        | "member_declaration"
        | "local_function_declaration" => {
            let signature = wrapper_signature(node)?;
            let kind = match signature.kind() {
                "function_signature" => "function",
                "getter_signature" | "setter_signature" => "property",
                _ => "constructor",
            };
            let name = signature
                .children_by_field_name("name", &mut signature.walk())
                .last()?;
            (kind, name)
        }
        "initialized_identifier" | "static_final_declaration" => {
            let parts = node.parent()?.parent()?;
            let kind = if parts.kind() == "declaration"
                && parts.parent()?.kind() == "member_declaration"
            {
                "field"
            } else if parts.kind() == "top_level_variable_declaration" {
                "variable"
            } else {
                return None;
            };
            (kind, node.child_by_field_name("name")?)
        }
        _ => return None,
    };
    let name = text(name_node, src);
    ident_ok(name).then(|| Def {
        kind,
        name_node,
        name: name.into(),
        owner: None,
    })
}

fn type_name(node: Node, src: &str) -> Option<String> {
    let mut cursor = node.walk();
    let mut names = node
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "type_identifier");
    let first = text(names.next()?, src);
    if let Some(second) = names.next() {
        Some(in_scope(first, text(second, src)))
    } else {
        Some(first.to_owned())
    }
}

pub(super) fn type_site(node: Node, src: &str) -> Option<Site> {
    let name = type_name(node, src)?;
    let (prefix, name) = name.rsplit_once("::").unwrap_or(("", &name));
    site(name, prefix, line(node), col(node))
}

fn explicit_constructor(node: Node, src: &str) -> Option<String> {
    let mut name = match node.kind() {
        "new_expression" | "const_object_expression" => {
            type_name(node.child_by_field_name("type")?, src)?
        }
        "constructor_invocation" => {
            let names = node
                .children_by_field_name("type", &mut node.walk())
                .map(|child| text(child, src))
                .collect::<Vec<_>>();
            if names.is_empty() {
                return None;
            }
            names.join("::")
        }
        _ => return None,
    };
    if let Some(constructor) = field(node, "constructor", src) {
        name = in_scope(&name, constructor);
    }
    Some(name)
}

fn source_path(node: Node, src: &str, depth: usize) -> Option<String> {
    if depth >= 3 {
        return None;
    }
    match node.kind() {
        "identifier" => {
            let name = text(node, src);
            ident_ok(name).then(|| name.to_owned())
        }
        "instantiation_expression" => {
            source_path(node.child_by_field_name("function")?, src, depth + 1)
        }
        "member_expression" => {
            let path = source_path(node.child_by_field_name("object")?, src, depth + 1)?;
            Some(in_scope(&path, field(node, "property", src)?))
        }
        _ => None,
    }
}

fn candidate(at: Node, expression: Node, src: &str) -> Option<String> {
    if let Some(name) = explicit_constructor(expression, src) {
        return Some(name);
    }
    if expression.kind() != "call_expression" {
        return None;
    }
    let path = source_path(expression.child_by_field_name("function")?, src, 0)?;
    let head = path.split("::").next()?;
    binding(at, head, src, false).is_none().then_some(path)
}

fn invocation(at: Node, path: &str, hint: &str) -> Option<Site> {
    let (owner, name) = path.rsplit_once("::").unwrap_or(("", path));
    let receiver = if owner.is_empty() {
        String::new()
    } else {
        format!("{SELECT}{owner}")
    };
    let mut result = site(name, &receiver, line(at), col(at))?;
    result.inference = Some(hint.into());
    Some(result)
}

fn call(node: Node, src: &str) -> Option<Site> {
    if let Some(path) = explicit_constructor(node, src) {
        return invocation(node, &path, EXPLICIT);
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let mut callee = node.child_by_field_name("function")?;
    if callee.kind() == "instantiation_expression" {
        callee = callee.child_by_field_name("function")?;
    }
    if matches!(
        callee.kind(),
        "member_expression" | "null_aware_member_expression"
    ) {
        let member = callee.child_by_field_name("property")?;
        let name = text(member, src);
        let receiver = callee
            .child_by_field_name("object")
            .or_else(|| callee.child(0))?;
        if receiver.kind() == "this" {
            return site(name, "this", line(member), col(member));
        }
        if receiver.kind() == "identifier"
            && let Some(ty) = binding(node, text(receiver, src), src, true)
        {
            return site(name, &ty?, line(member), col(member));
        }
        let inner = if receiver.kind() == "parenthesized_expression" {
            receiver.named_child(0)?
        } else {
            receiver
        };
        if let Some(path) = candidate(node, inner, src) {
            return site(name, &format!("{CREATED}{path}"), line(member), col(member));
        }
        if callee.kind() == "null_aware_member_expression" {
            return None;
        }
    }
    let path = source_path(callee, src, 0)?;
    let head = path.split("::").next()?;
    if binding(node, head, src, false).is_some() {
        return None;
    }
    invocation(callee, &path, IMPLICIT)
}

fn binding(at: Node, name: &str, src: &str, infer_type: bool) -> Option<Option<String>> {
    let mut child = at;
    let mut remaining = 256usize;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "block" => {
                let mut prior = child.prev_named_sibling();
                while let Some(statement) = prior {
                    if remaining == 0 {
                        return Some(None);
                    }
                    remaining -= 1;
                    if let Some(ty) = local_variable(statement, name, src, infer_type) {
                        return Some(ty);
                    }
                    prior = statement.prev_named_sibling();
                }
            }
            "method_declaration"
            | "function_declaration"
            | "getter_declaration"
            | "setter_declaration"
            | "local_function_declaration" => {
                if let Some(signature) = wrapper_signature(parent)
                    && let Some(params) = signature.child_by_field_name("parameters")
                    && let Some(ty) = parameter(params, name, src)
                {
                    return Some(ty);
                }
            }
            "class_body" | "extension_body" | "enum_body" => {
                for member in parent.named_children(&mut parent.walk()) {
                    if remaining == 0 {
                        return Some(None);
                    }
                    remaining -= 1;
                    let Some(declaration) = child_kind(member, "declaration") else {
                        continue;
                    };
                    if let Some(list) = child_kind(declaration, "initialized_identifier_list")
                        && let Some(ty) = variable(list, name, src, infer_type)
                    {
                        return if let Some(annotation) = child_kind(declaration, "type") {
                            Some(type_name(annotation, src))
                        } else {
                            Some(ty)
                        };
                    }
                }
            }
            "function_expression" => {
                if let Some(params) = parent.child_by_field_name("parameters")
                    && let Some(ty) = parameter(params, name, src)
                {
                    return Some(ty);
                }
            }
            "for_statement" | "for_element" => {
                if let Some(init) = parent.child_by_field_name("init")
                    && init != child
                    && let Some(ty) = local_variable(init, name, src, infer_type)
                {
                    return Some(ty);
                }
                if parent.child_by_field_name("value") != Some(child) {
                    if field(parent, "name", src) == Some(name) {
                        return Some(child_kind(parent, "type").and_then(|ty| type_name(ty, src)));
                    }
                    if pattern_binds(parent, name, src) {
                        return Some(None);
                    }
                }
            }
            "try_statement" if child.kind() == "block" => {
                if let Some(catch) = child.prev_named_sibling()
                    && catch.kind() == "catch_clause"
                    && ["exception", "stack_trace"]
                        .into_iter()
                        .any(|key| field(catch, key, src) == Some(name))
                {
                    return Some(None);
                }
            }
            "switch_statement_case" | "switch_expression_case"
                if pattern_binds(parent, name, src) =>
            {
                return Some(None);
            }
            "if_statement" | "if_element"
                if parent.child_by_field_name("consequence") == Some(child)
                    && pattern_binds(parent, name, src) =>
            {
                return Some(None);
            }
            _ => {}
        }
        child = parent;
    }
    None
}

fn local_variable(node: Node, name: &str, src: &str, infer_type: bool) -> Option<Option<String>> {
    if node.kind() != "local_variable_declaration" {
        return None;
    }
    if let Some(declaration) = child_kind(node, "initialized_variable_declaration") {
        return variable(declaration, name, src, infer_type);
    }
    let pattern = child_kind(node, "pattern_variable_declaration")?;
    pattern_binds(pattern, name, src).then_some(None)
}

fn pattern_binds(owner: Node, name: &str, src: &str) -> bool {
    let mut pending: Vec<_> = owner
        .named_children(&mut owner.walk())
        .filter(|node| node.kind().ends_with("_pattern"))
        .collect();
    while let Some(pattern) = pending.pop() {
        if pattern.kind() == "variable_pattern" && field(pattern, "name", src) == Some(name) {
            return true;
        }
        if pattern.kind() != "constant_pattern" {
            pending.extend(pattern.named_children(&mut pattern.walk()));
        }
    }
    false
}

fn parameter(params: Node, name: &str, src: &str) -> Option<Option<String>> {
    for parameter in params.named_children(&mut params.walk()) {
        if parameter.kind() == "optional_formal_parameters"
            && let Some(ty) = self::parameter(parameter, name, src)
        {
            return Some(ty);
        }
        if parameter.kind() == "formal_parameter" {
            let identifier = parameter
                .child_by_field_name("name")
                .or_else(|| child_kind(parameter, "identifier"));
            if identifier.is_some_and(|id| text(id, src) == name) {
                return Some(child_kind(parameter, "type").and_then(|ty| type_name(ty, src)));
            }
        }
    }
    None
}

fn variable(node: Node, name: &str, src: &str, infer_type: bool) -> Option<Option<String>> {
    let declaration = if field(node, "name", src) == Some(name) {
        node
    } else {
        node.named_children(&mut node.walk()).find(|child| {
            child.kind() == "initialized_identifier" && field(*child, "name", src) == Some(name)
        })?
    };
    if !infer_type {
        return Some(None);
    }
    if let Some(ty) = child_kind(node, "type") {
        return Some(type_name(ty, src));
    }
    // Constructor-shaped calls become type evidence only after linking.
    let value = declaration.child_by_field_name("value");
    Some(
        value
            .and_then(|value| candidate(value, value, src))
            .map(|path| format!("{CREATED}{path}")),
    )
}
