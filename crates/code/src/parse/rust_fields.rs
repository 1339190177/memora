//! Resolve named field accesses using nominal Rust types and lexical bindings.
use super::{Symbol, text};
use crate::lang::{col, ident_ok, line, semantic::push_field_site, site};
use tree_sitter::Node;

const SCOPE_LIMIT: usize = 256;
const BINDING_LIMIT: usize = 4096;

pub(super) fn definition(node: Node<'_>) -> Option<&'static str> {
    match node.kind() {
        "field_declaration"
            if node
                .parent()
                .and_then(|list| list.parent())
                .is_some_and(|owner| matches!(owner.kind(), "struct_item" | "enum_variant")) =>
        {
            Some("field")
        }
        "enum_variant" => Some("variant"),
        _ => None,
    }
}

pub(super) fn observe(node: Node<'_>, src: &str, symbol: &mut Symbol) {
    if node.kind() != "field_expression" {
        return;
    }
    if method_callee(node) {
        return;
    }
    let Some(field) = node
        .child_by_field_name("field")
        .filter(|field| field.kind() == "field_identifier")
    else {
        return;
    };
    let Some(value) = node.child_by_field_name("value") else {
        return;
    };
    let receiver = text(value, src);
    let receiver = if ident_ok(receiver) { receiver } else { "*" };
    let Some(mut access) = site(text(field, src), receiver, line(field), col(field)) else {
        return;
    };
    access.inferred_type = receiver_type(value, src);
    let (read, write) = access_mode(node);
    push_field_site(symbol, access, read, write);
}

fn method_callee(mut node: Node<'_>) -> bool {
    if let Some(parent) = node
        .parent()
        .filter(|parent| parent.kind() == "generic_function")
        && parent.child_by_field_name("function") == Some(node)
    {
        node = parent;
    }
    node.parent().is_some_and(|parent| {
        parent.kind() == "call_expression" && parent.child_by_field_name("function") == Some(node)
    })
}

fn access_mode(mut node: Node<'_>) -> (bool, bool) {
    for _ in 0..SCOPE_LIMIT {
        let Some(parent) = node.parent() else {
            break;
        };
        match parent.kind() {
            "assignment_expression" if parent.child_by_field_name("left") == Some(node) => {
                return (false, true);
            }
            "compound_assignment_expr" if parent.child_by_field_name("left") == Some(node) => {
                return (true, true);
            }
            "parenthesized_expression" | "tuple_expression" | "array_expression" => {
                node = parent;
            }
            _ => break,
        }
    }
    (true, false)
}

fn nominal_type(mut node: Node<'_>, src: &str) -> Option<String> {
    for _ in 0..12 {
        match node.kind() {
            "reference_type" | "generic_type" | "generic_type_with_turbofish" => {
                node = node.child_by_field_name("type")?;
            }
            "type_identifier" | "scoped_type_identifier" => {
                let path = text(node, src)
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .collect::<String>();
                let segments = path.strip_prefix("::").unwrap_or(&path).split("::");
                return (path.len() <= 180
                    && segments
                        .into_iter()
                        .all(|part| ident_ok(part.strip_prefix("r#").unwrap_or(part))))
                .then_some(path);
            }
            _ => return None,
        }
    }
    None
}

fn mentions_binding(node: Node<'_>, name: &str, src: &str) -> bool {
    let binding = text(node, src);
    binding.len() > BINDING_LIMIT
        || binding
            .split(|ch: char| !ch.is_alphanumeric() && !matches!(ch, '_' | '#'))
            .any(|part| part == name)
}

fn simple_binding<'src>(pattern: Node<'_>, src: &'src str) -> Option<&'src str> {
    match pattern.kind() {
        "identifier" => Some(text(pattern, src)),
        "mut_pattern" => pattern.named_child(1).and_then(|n| simple_binding(n, src)),
        _ => None,
    }
}

fn struct_literal(mut value: Node<'_>, src: &str) -> Option<String> {
    for _ in 0..12 {
        match value.kind() {
            "struct_expression" => {
                return nominal_type(value.child_by_field_name("name")?, src);
            }
            "parenthesized_expression" => value = value.named_child(0)?,
            "reference_expression" => value = value.child_by_field_name("value")?,
            _ => return None,
        }
    }
    None
}

fn enclosing_impl(value: Node<'_>) -> Option<Node<'_>> {
    let mut node = value;
    for _ in 0..SCOPE_LIMIT {
        let parent = node.parent()?;
        if parent.kind() == "impl_item" {
            return Some(parent);
        }
        if matches!(parent.kind(), "mod_item" | "trait_item") {
            break;
        }
        node = parent;
    }
    None
}

fn receiver_type(value: Node<'_>, src: &str) -> Option<String> {
    let mut receiver = value;
    for _ in 0..12 {
        if receiver.kind() != "parenthesized_expression" {
            break;
        }
        receiver = receiver.named_child(0)?;
    }
    let ty = match receiver.kind() {
        "self" => Some("Self".into()),
        "identifier" => lexical_type(receiver, src),
        _ => struct_literal(receiver, src),
    }?;
    let (type_site, ty) = if ty == "Self" {
        let impl_type = enclosing_impl(value)?.child_by_field_name("type")?;
        (impl_type, nominal_type(impl_type, src)?)
    } else {
        (value, ty)
    };
    // File imports index only the file-level namespace. Preserve the access
    // without a target when inline modules or locally declared types own it.
    module_type(type_site, &ty, src).then_some(ty)
}

fn module_type(value: Node<'_>, ty: &str, src: &str) -> bool {
    let first = ty.split("::").next().unwrap_or("");
    let mut node = value;
    let mut remaining = SCOPE_LIMIT;
    while let Some(parent) = node.parent() {
        let Some(budget) = remaining.checked_sub(1) else {
            return false;
        };
        remaining = budget;
        match parent.kind() {
            "mod_item" => return false,
            "block" => {
                // Bound the sibling scan so an access in a generated block
                // cannot make us revisit every sibling for every field site.
                let Some(budget) = remaining.checked_sub(parent.named_child_count()) else {
                    return false;
                };
                remaining = budget;
                let mut cursor = parent.walk();
                if parent.named_children(&mut cursor).any(|item| {
                    let named = matches!(
                        item.kind(),
                        "struct_item" | "union_item" | "enum_item" | "type_item" | "mod_item"
                    ) && item
                        .child_by_field_name("name")
                        .is_some_and(|name| text(name, src) == first);
                    named
                        || item.kind() == "use_declaration"
                            && (mentions_binding(item, first, src) || text(item, src).contains('*'))
                }) {
                    return false;
                }
            }
            "function_item" | "impl_item"
                if parent
                    .child_by_field_name("type_parameters")
                    .is_some_and(|params| {
                        let mut cursor = params.walk();
                        params.named_children(&mut cursor).any(|param| {
                            param.kind() == "type_parameter"
                                && param
                                    .child_by_field_name("name")
                                    .is_some_and(|name| text(name, src) == first)
                        })
                    }) =>
            {
                return false;
            }
            _ => {}
        }
        node = parent;
    }
    true
}

fn lexical_type(value: Node<'_>, src: &str) -> Option<String> {
    let name = text(value, src);
    let mut node = value;
    let mut budget = SCOPE_LIMIT;
    while let Some(parent) = node.parent() {
        budget = budget.checked_sub(1)?;
        match parent.kind() {
            "block" => {
                let mut previous = node.prev_named_sibling();
                while let Some(stmt) = previous {
                    budget = budget.checked_sub(1)?;
                    previous = stmt.prev_named_sibling();
                    if stmt.kind() != "let_declaration" {
                        continue;
                    }
                    let pattern = stmt.child_by_field_name("pattern")?;
                    if !mentions_binding(pattern, name, src) {
                        continue;
                    }
                    if simple_binding(pattern, src)? != name {
                        return None;
                    }
                    return if let Some(ty) = stmt.child_by_field_name("type") {
                        nominal_type(ty, src)
                    } else {
                        struct_literal(stmt.child_by_field_name("value")?, src)
                    };
                }
            }
            "function_item" | "closure_expression" => {
                let parameters = parent.child_by_field_name("parameters")?;
                let mut cursor = parameters.walk();
                for parameter in parameters.named_children(&mut cursor) {
                    let pattern = parameter
                        .child_by_field_name("pattern")
                        .unwrap_or(parameter);
                    if mentions_binding(pattern, name, src) {
                        if simple_binding(pattern, src)? != name {
                            return None;
                        }
                        return nominal_type(parameter.child_by_field_name("type")?, src);
                    }
                }
                if parent.kind() == "function_item" {
                    return None;
                }
            }
            "for_expression" | "match_arm" => {
                if parent
                    .child_by_field_name("pattern")
                    .is_some_and(|pattern| mentions_binding(pattern, name, src))
                {
                    return None;
                }
            }
            "if_expression" | "while_expression"
                if parent
                    .child_by_field_name("condition")
                    .is_some_and(|condition| {
                        matches!(condition.kind(), "let_condition" | "let_chain")
                            && mentions_binding(condition, name, src)
                    }) =>
            {
                return None;
            }
            _ => {}
        }
        node = parent;
    }
    None
}
