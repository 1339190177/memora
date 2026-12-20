//! C# declarations and statically identifiable call sites.
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract(
        &Spec {
            family: Family::CSharp,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_declaration" | "struct_declaration" | "record_declaration" => "type",
        "interface_declaration" => "interface",
        "enum_declaration" => "enum",
        "delegate_declaration" => "type",
        "constructor_declaration" | "method_declaration" | "local_function_statement" => "function",
        "property_declaration" => "property",
        "enum_member_declaration" => "field",
        "variable_declarator"
            if node
                .parent()
                .and_then(|declaration| declaration.parent())
                .is_some_and(|parent| {
                    matches!(
                        parent.kind(),
                        "field_declaration" | "event_field_declaration"
                    )
                }) =>
        {
            "field"
        }
        _ => return None,
    };
    let (name_node, name) = walk::name_field(node, src)?;
    Some(Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    if !matches!(
        node.kind(),
        "namespace_declaration" | "file_scoped_namespace_declaration"
    ) {
        return None;
    }
    let name = qualified_name(node.child_by_field_name("name")?, src, 0)?;
    Some(if current.is_empty() {
        name
    } else {
        format!("{current}::{name}")
    })
}

fn qualified_name(node: Node, src: &str, depth: usize) -> Option<String> {
    if depth >= 32 {
        return None;
    }
    match node.kind() {
        "nullable_type" => qualified_name(node.child_by_field_name("type")?, src, depth + 1),
        "qualified_name" => {
            let qualifier = qualified_name(node.child_by_field_name("qualifier")?, src, depth + 1)?;
            let name = qualified_name(node.child_by_field_name("name")?, src, depth + 1)?;
            Some(format!("{qualifier}::{name}"))
        }
        "alias_qualified_name" if field(node, "alias", src) == Some("global") => {
            let name = qualified_name(node.child_by_field_name("name")?, src, depth + 1)?;
            Some(format!("::{name}"))
        }
        "generic_name" => qualified_name(node.named_child(0)?, src, depth + 1),
        "identifier" => {
            let name = text(node, src).trim_start_matches('@');
            ident_ok(name).then(|| name.to_owned())
        }
        _ => None,
    }
}

fn call(node: Node, src: &str) -> Option<Site> {
    match node.kind() {
        "object_creation_expression" => type_site(node.child_by_field_name("type")?, src),
        "invocation_expression" => {
            let function = node.child_by_field_name("function")?;
            if function.kind() == "member_access_expression" {
                let name = function.child_by_field_name("name")?;
                let receiver = function.child_by_field_name("expression")?;
                let ty = match receiver.kind() {
                    "this" => Some("this".into()),
                    "identifier" => local_type(receiver, text(receiver, src), src).flatten(),
                    "object_creation_expression" | "cast_expression" => receiver
                        .child_by_field_name("type")
                        .and_then(|ty| receiver_type(ty, src)),
                    _ => None,
                };
                site(
                    &qualified_name(name, src, 0)?,
                    ty.as_deref().unwrap_or("*"),
                    line(name),
                    col(name),
                )
            } else if matches!(function.kind(), "identifier" | "generic_name") {
                let name = qualified_name(function, src, 0)?;
                if local_type(function, &name, src).is_some() {
                    return None;
                }
                site(&name, "", line(function), col(function))
            } else {
                None
            }
        }
        _ => None,
    }
}

// A known binding with an unsupported type still shadows a method of the same name.
fn local_type(node: Node, name: &str, src: &str) -> Option<Option<String>> {
    let mut child = node;
    let mut remaining = 512usize;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "block" => {
                let mut previous = child.prev_named_sibling();
                while let Some(statement) = previous {
                    let Some(next) = remaining.checked_sub(1) else {
                        return Some(None);
                    };
                    remaining = next;
                    if statement.kind() == "local_declaration_statement"
                        && let Some(binding) = variable_type(statement, name, src)
                    {
                        return Some(binding);
                    }
                    previous = statement.prev_named_sibling();
                }
            }
            "method_declaration" | "constructor_declaration" | "local_function_statement" => {
                let parameters = parent.child_by_field_name("parameters")?;
                let mut cursor = parameters.walk();
                return parameters
                    .named_children(&mut cursor)
                    .find(|parameter| field(*parameter, "name", src) == Some(name))
                    .map(|parameter| receiver_type(parameter.child_by_field_name("type")?, src));
            }
            "anonymous_method_expression" | "lambda_expression" => return Some(None),
            _ => {}
        }
        child = parent;
    }
    None
}

fn variable_type(statement: Node, name: &str, src: &str) -> Option<Option<String>> {
    let mut cursor = statement.walk();
    let declaration = statement
        .named_children(&mut cursor)
        .find(|child| child.kind() == "variable_declaration")?;
    let mut cursor = declaration.walk();
    let declarator = declaration.named_children(&mut cursor).find(|child| {
        child.kind() == "variable_declarator" && field(*child, "name", src) == Some(name)
    })?;
    let ty = declaration.child_by_field_name("type")?;
    if ty.kind() == "implicit_type" {
        let initializer = declarator
            .named_children(&mut declarator.walk())
            .filter(|child| !child.is_extra())
            .nth(1);
        Some(
            initializer
                .filter(|child| {
                    matches!(
                        child.kind(),
                        "object_creation_expression" | "cast_expression"
                    )
                })
                .and_then(|child| child.child_by_field_name("type"))
                .and_then(|ty| receiver_type(ty, src)),
        )
    } else {
        Some(receiver_type(ty, src))
    }
}

fn receiver_type(node: Node, src: &str) -> Option<String> {
    if matches!(text(node, src), "dynamic" | "var") {
        return None;
    }
    let name = qualified_name(node, src, 0)?;
    if !name.starts_with("::") && has_using_alias(node, name.split("::").next()?, src) {
        return None;
    }
    Some(name)
}

fn has_using_alias(mut node: Node, name: &str, src: &str) -> bool {
    while let Some(parent) = node.parent() {
        if matches!(
            parent.kind(),
            "compilation_unit" | "file_scoped_namespace_declaration"
        ) || (parent.kind() == "declaration_list"
            && parent
                .parent()
                .is_some_and(|node| node.kind() == "namespace_declaration"))
        {
            let mut cursor = parent.walk();
            for (index, item) in parent.named_children(&mut cursor).enumerate() {
                match item.kind() {
                    "using_directive" if field(item, "name", src) == Some(name) => return true,
                    "using_directive" | "extern_alias_directive" | "global_attribute" => {}
                    _ if item.is_extra() => {}
                    _ => break,
                }
                if index == 512 {
                    return true;
                }
            }
        }
        node = parent;
    }
    false
}

pub(super) fn type_site(node: Node, src: &str) -> Option<Site> {
    let qualified = receiver_type(node, src)?;
    let (scope, name) = match qualified.rsplit_once("::") {
        Some(("", name)) => ("::", name),
        Some(parts) => parts,
        None => ("", qualified.as_str()),
    };
    site(name, scope, line(node), col(node))
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "compilation_unit"
            | "file_scoped_namespace_declaration"
            | "namespace_declaration"
            | "declaration_list" => {
                let mut cursor = node.walk();
                stack.extend(node.named_children(&mut cursor));
            }
            "using_directive" => {
                let mut cursor = node.walk();
                let target = node
                    .named_children(&mut cursor)
                    .filter(|child| !child.is_extra())
                    .last();
                if let Some(target) = target.and_then(|target| qualified_name(target, src, 0)) {
                    let local = field(node, "name", src).unwrap_or("*");
                    let module = target.trim_start_matches("::").replace("::", ".");
                    walk::bind_import(&mut out, node, &module, "*", local);
                }
            }
            _ => {}
        }
    }
    out.sort_unstable_by_key(|item| item.line);
    out
}

/// Resolve from the nearest matching scope. An ambiguous declaration in that
/// scope prevents falling back to an unrelated symbol in an outer scope.
pub(crate) fn resolve_target<T>(
    caller: &str,
    receiver: &str,
    name: &str,
    resolve_type: bool,
    lookup: impl Fn(&str, bool) -> Option<Option<T>>,
) -> Option<T> {
    let enclosing = caller.rsplit_once("::").map_or("", |(owner, _)| owner);
    if receiver == "*" {
        return None;
    }
    if receiver == "this" || receiver.is_empty() && !resolve_type {
        if receiver.is_empty()
            && let Some(target) = lookup(&format!("{caller}::{name}"), false)
        {
            return target;
        }
        return lookup(&in_scope(enclosing, name), false).flatten();
    }
    if resolve_type {
        let qualified = if receiver == "::" {
            format!("::{name}")
        } else {
            in_scope(receiver, name)
        };
        return in_enclosing_scopes(enclosing, &qualified, |qualified| lookup(qualified, true));
    }
    let declaring_type = in_enclosing_scopes(enclosing, receiver, |qualified| {
        lookup(qualified, true).map(|found| found.map(|_| qualified.to_owned()))
    })?;
    lookup(&in_scope(&declaring_type, name), false).flatten()
}

fn in_enclosing_scopes<T>(
    mut scope: &str,
    name: &str,
    lookup: impl Fn(&str) -> Option<Option<T>>,
) -> Option<T> {
    if let Some(absolute) = name.strip_prefix("::") {
        return lookup(absolute).flatten();
    }
    loop {
        if let Some(target) = lookup(&in_scope(scope, name)) {
            return target;
        }
        if scope.is_empty() {
            return None;
        }
        scope = scope.rsplit_once("::").map_or("", |(owner, _)| owner);
    }
}

pub(crate) fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<Option<T>> {
    let first = matches.next()?;
    Some(matches.next().is_none().then_some(first))
}

fn in_scope(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}
