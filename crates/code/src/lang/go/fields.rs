//! Infer direct Go field selections using lexical bindings and explicit types.
use super::{Def, Symbol, field, ident_ok, text};
use crate::lang::{col, line, semantic, site};
use tree_sitter::Node;

fn field_declaration(node: Node<'_>) -> Option<Node<'_>> {
    let mut child = node;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "field_declaration" => return Some(parent),
            "qualified_type" | "generic_type" => child = parent,
            _ => return None,
        }
    }
    None
}

pub(super) fn declaration_node<'a>(node: Node<'a>, def: &Def<'a>) -> Node<'a> {
    if def.kind == "field" {
        field_declaration(node).unwrap_or(node)
    } else {
        node
    }
}

pub(super) fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let declaration = field_declaration(node)?;
    let list = declaration.parent()?;
    let container = list
        .parent()
        .filter(|parent| parent.kind() == "struct_type")?;
    let owner = container.parent()?;
    if !matches!(owner.kind(), "type_spec" | "type_alias") {
        return None;
    }
    let named = declaration
        .children_by_field_name("name", &mut declaration.walk())
        .any(|name| name == node);
    let embedded = declaration.child_by_field_name("name").is_none()
        && bare_name(declaration.child_by_field_name("type")?) == Some(node);
    let name = text(node, src);
    ((named || embedded) && ident_ok(name) && name != "_").then(|| Def {
        kind: "field",
        name_node: node,
        name: name.to_owned(),
        owner: None,
    })
}

fn first_child(node: Node<'_>) -> Option<Node<'_>> {
    node.named_children(&mut node.walk())
        .find(|child| !child.is_extra())
}

fn bare_name(mut ty: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        ty = match ty.kind() {
            "type_identifier" => return Some(ty),
            "qualified_type" => return ty.child_by_field_name("name"),
            "generic_type" => ty.child_by_field_name("type")?,
            "pointer_type" | "parenthesized_type" => first_child(ty)?,
            _ => return None,
        };
    }
    None
}

fn named_type(mut ty: Node<'_>, src: &str) -> Option<String> {
    for _ in 0..16 {
        ty = match ty.kind() {
            "type_identifier" => {
                let name = text(ty, src);
                return (ident_ok(name) && binding(ty, name, src).is_none())
                    .then(|| name.to_owned());
            }
            "qualified_type" => {
                let package = field(ty, "package", src)?;
                let name = field(ty, "name", src)?;
                return (ident_ok(package)
                    && ident_ok(name)
                    && binding(ty, package, src).is_none())
                .then(|| format!("{package}.{name}"));
            }
            "pointer_type" | "parenthesized_type" => first_child(ty)?,
            "generic_type" => ty.child_by_field_name("type")?,
            _ => return None,
        };
    }
    None
}

enum Binding<'a> {
    Typed(Node<'a>),
    Initializer(Node<'a>),
    Other,
}

fn name_index(list: Node<'_>, name: &str, src: &str) -> Option<usize> {
    list.named_children(&mut list.walk())
        .filter(|node| !node.is_extra())
        .position(|node| node.kind() == "identifier" && text(node, src) == name)
}

fn declaration<'a>(node: Node<'a>, name: &str, src: &str) -> Option<Binding<'a>> {
    match node.kind() {
        "short_var_declaration" => {
            let left = node.child_by_field_name("left")?;
            let index = name_index(left, name, src)?;
            let right = node.child_by_field_name("right")?;
            let mut right_cursor = right.walk();
            let value = right
                .named_children(&mut right_cursor)
                .filter(|item| !item.is_extra())
                .nth(index);
            Some(
                if left
                    .named_children(&mut left.walk())
                    .filter(|item| !item.is_extra())
                    .count()
                    == right
                        .named_children(&mut right.walk())
                        .filter(|item| !item.is_extra())
                        .count()
                {
                    value.map_or(Binding::Other, Binding::Initializer)
                } else {
                    Binding::Other
                },
            )
        }
        "var_spec"
        | "parameter_declaration"
        | "variadic_parameter_declaration"
        | "type_parameter_declaration"
        | "const_spec"
        | "type_spec"
        | "type_alias" => {
            let mut cursor = node.walk();
            let index = node
                .children_by_field_name("name", &mut cursor)
                .position(|item| text(item, src) == name)?;
            if matches!(node.kind(), "var_spec" | "parameter_declaration") {
                if let Some(ty) = node.child_by_field_name("type") {
                    return Some(Binding::Typed(ty));
                }
                if let Some(values) = node.child_by_field_name("value") {
                    let mut cursor = values.walk();
                    let mut names = node.walk();
                    if node.children_by_field_name("name", &mut names).count()
                        == values
                            .named_children(&mut cursor)
                            .filter(|node| !node.is_extra())
                            .count()
                    {
                        return Some(Binding::Initializer(
                            values
                                .named_children(&mut cursor)
                                .filter(|node| !node.is_extra())
                                .nth(index)?,
                        ));
                    }
                }
            }
            Some(Binding::Other)
        }
        "var_declaration" | "var_spec_list" | "const_declaration" | "type_declaration" => node
            .named_children(&mut node.walk())
            .find_map(|item| declaration(item, name, src)),
        "labeled_statement" => node
            .named_children(&mut node.walk())
            .find_map(|item| declaration(item, name, src)),
        "receive_statement" | "range_clause" => {
            if !node
                .children(&mut node.walk())
                .any(|item| item.kind() == ":=")
            {
                return None;
            }
            name_index(node.child_by_field_name("left")?, name, src).map(|_| Binding::Other)
        }
        _ => None,
    }
}

fn binding<'a>(at: Node<'a>, name: &str, src: &str) -> Option<Binding<'a>> {
    visible_binding(at, name, src, true)
}

pub(super) fn shadows_call(at: Node<'_>, name: &str, src: &str) -> bool {
    visible_binding(at, name, src, false).is_some()
}

fn visible_binding<'a>(
    at: Node<'a>,
    name: &str,
    src: &str,
    package_scope: bool,
) -> Option<Binding<'a>> {
    let mut current = at;
    let mut remaining = 512;
    while let Some(parent) = current.parent() {
        let found = match parent.kind() {
            "source_file" if !package_scope => return None,
            "statement_list" | "source_file" => {
                let mut previous = if parent.kind() == "source_file" {
                    parent.named_child(parent.named_child_count().saturating_sub(1))
                } else {
                    current.prev_named_sibling()
                };
                let mut found = None;
                while let Some(item) = previous {
                    if remaining == 0 {
                        return Some(Binding::Other);
                    }
                    remaining -= 1;
                    if item != current {
                        found = declaration(item, name, src);
                        if parent.kind() == "source_file"
                            && matches!(item.kind(), "type_declaration")
                            && found.is_some()
                        {
                            // A named package type is resolved using the package index.
                            return None;
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    previous = item.prev_named_sibling();
                }
                found
            }
            "function_declaration" | "method_declaration" | "func_literal" => {
                let keys: &[_] = if parent.child_by_field_name("body") == Some(current) {
                    &["receiver", "parameters", "result", "type_parameters"]
                } else if matches!(current.kind(), "parameter_list" | "type_identifier") {
                    &["type_parameters"]
                } else {
                    &[]
                };
                keys.iter()
                    .filter_map(|key| parent.child_by_field_name(key))
                    .filter(|node| matches!(node.kind(), "parameter_list" | "type_parameter_list"))
                    .find_map(|list| {
                        list.named_children(&mut list.walk())
                            .find_map(|item| declaration(item, name, src))
                    })
            }
            "if_statement"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "for_clause" => {
                let initializer = parent.child_by_field_name("initializer");
                let alias = parent.child_by_field_name("alias");
                if matches!(current.kind(), "type_case" | "default_case")
                    && alias.is_some_and(|alias| name_index(alias, name, src).is_some())
                    && current.named_children(&mut current.walk()).any(|child| {
                        child.kind() == "statement_list"
                            && child.byte_range().contains(&at.start_byte())
                    })
                {
                    return Some(Binding::Other);
                }
                initializer
                    .filter(|node| node.end_byte() <= current.start_byte())
                    .and_then(|node| declaration(node, name, src))
            }
            "for_statement" | "communication_case" => parent
                .named_children(&mut parent.walk())
                .find(|node| {
                    matches!(
                        node.kind(),
                        "for_clause" | "range_clause" | "receive_statement"
                    )
                })
                .filter(|node| node.end_byte() <= current.start_byte())
                .and_then(|node| {
                    declaration(
                        node.child_by_field_name("initializer").unwrap_or(node),
                        name,
                        src,
                    )
                }),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        current = parent;
    }
    None
}

fn receiver_type(node: Node<'_>, src: &str, depth: usize) -> Option<String> {
    if depth >= 16 {
        return None;
    }
    match node.kind() {
        "identifier" => match binding(node, text(node, src), src)? {
            Binding::Typed(ty) => named_type(ty, src),
            Binding::Initializer(value) => receiver_type(value, src, depth + 1),
            Binding::Other => None,
        },
        "composite_literal" | "type_assertion_expression" | "type_conversion_expression" => {
            named_type(node.child_by_field_name("type")?, src)
        }
        "parenthesized_expression" => receiver_type(first_child(node)?, src, depth + 1),
        "unary_expression" if matches!(field(node, "operator", src)?, "*" | "&") => {
            receiver_type(node.child_by_field_name("operand")?, src, depth + 1)
        }
        _ => None,
    }
}

fn selection_use(mut node: Node<'_>, src: &str) -> (bool, bool) {
    for _ in 0..16 {
        let Some(parent) = node.parent() else {
            break;
        };
        match parent.kind() {
            "parenthesized_expression" | "expression_list" => node = parent,
            "inc_statement" | "dec_statement" => return (true, true),
            "assignment_statement" if parent.child_by_field_name("left") == Some(node) => {
                return (
                    field(parent, "operator", src).is_some_and(|op| op != "="),
                    true,
                );
            }
            _ => break,
        }
    }
    (true, false)
}

pub(super) fn observe(node: Node<'_>, src: &str, symbol: &mut Symbol) {
    if node.kind() != "selector_expression" || semantic::is_call_target(node) {
        return;
    }
    let Some(member) = node.child_by_field_name("field") else {
        return;
    };
    let Some(operand) = node.child_by_field_name("operand") else {
        return;
    };
    let name = text(member, src);
    if !ident_ok(name) {
        return;
    }
    let ty = receiver_type(operand, src, 0);
    let receiver = if operand.kind() == "identifier" && ident_ok(text(operand, src)) {
        text(operand, src)
    } else {
        ty.as_deref().unwrap_or("*")
    };
    let Some(mut access) = site(name, receiver, line(member), col(member)) else {
        return;
    };
    access.inferred_type = ty;
    let (read, write) = selection_use(node, src);
    semantic::push_field_site(symbol, access, read, write);
}
