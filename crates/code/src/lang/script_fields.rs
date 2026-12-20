//! JavaScript and TypeScript field declarations and receiver evidence.
use super::{Family, col, ident_ok, line, semantic, site, text};
use crate::graph::Site;
use std::collections::HashMap;
use tree_sitter::Node;

pub(crate) const LOCAL_OWNER: &str = "script_field_owner";

pub(crate) fn supports(family: Family) -> bool {
    matches!(family, Family::JavaScript | Family::TypeScript)
}

fn field_name<'src>(name: Node, src: &'src str) -> Option<&'src str> {
    let name_text = text(name, src);
    let ident = match name.kind() {
        "property_identifier" => name_text,
        "private_property_identifier" => name_text.strip_prefix('#')?,
        _ => return None,
    };
    ident_ok(ident).then_some(name_text)
}

pub(crate) fn declaration<'tree>(node: Node<'tree>, src: &str) -> Option<Node<'tree>> {
    if !matches!(
        node.kind(),
        "public_field_definition" | "field_definition" | "property_signature"
    ) {
        return None;
    }
    let body = node.parent()?;
    let owner = body.parent()?;
    let key = match (node.kind(), body.kind(), owner.kind()) {
        (
            "public_field_definition" | "field_definition",
            "class_body",
            "class_declaration" | "abstract_class_declaration",
        ) => {
            if node.kind() == "field_definition" {
                "property"
            } else {
                "name"
            }
        }
        ("property_signature", "interface_body", "interface_declaration") => "name",
        _ => return None,
    };
    let name = node.child_by_field_name(key)?;
    field_name(name, src).map(|_| name)
}

fn static_member(member: Node) -> bool {
    let mut cursor = member.walk();
    member
        .children(&mut cursor)
        .any(|node| node.kind() == "static")
}

// Only the immediately enclosing class member determines "this". An
// intervening arrow preserves it. An ordinary function or object method binds
// a different receiver, including when its name matches a class method.
fn this_class(mut node: Node) -> Option<(Node, bool)> {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "method_definition"
            | "class_static_block"
            | "field_definition"
            | "public_field_definition" => {
                if parent.child_by_field_name("body") != Some(node)
                    && parent.child_by_field_name("value") != Some(node)
                {
                    return None;
                }
                if parent
                    .child_by_field_name("parameters")
                    .is_some_and(|parameters| {
                        let mut cursor = parameters.walk();
                        parameters.named_children(&mut cursor).any(|parameter| {
                            parameter
                                .child_by_field_name("pattern")
                                .is_some_and(|pattern| pattern.kind() == "this")
                        })
                    })
                {
                    return None;
                }
                let body = parent.parent().filter(|node| node.kind() == "class_body")?;
                let owner = body.parent()?;
                return Some((
                    owner,
                    parent.kind() == "class_static_block" || static_member(parent),
                ));
            }
            "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "class"
            | "class_body" => return None,
            _ => node = parent,
        }
    }
    None
}

fn has_member(owner: Node, name: &str, is_static: bool, src: &str) -> bool {
    let Some(body) = owner.child_by_field_name("body") else {
        return false;
    };
    let mut cursor = body.walk();
    body.named_children(&mut cursor).any(|member| {
        static_member(member) == is_static
            && declaration(member, src).is_some_and(|id| text(id, src) == name)
    })
}

fn relation_access(mut node: Node) -> (bool, bool) {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "parenthesized_expression"
            | "non_null_expression"
            | "object_pattern"
            | "array_pattern"
            | "rest_pattern" => node = parent,
            "pair_pattern" if parent.child_by_field_name("value") == Some(node) => node = parent,
            "assignment_pattern" if parent.child_by_field_name("left") == Some(node) => {
                node = parent
            }
            "assignment_expression" | "for_in_statement"
                if parent.child_by_field_name("left") == Some(node) =>
            {
                return (false, true);
            }
            "augmented_assignment_expression"
                if parent.child_by_field_name("left") == Some(node) =>
            {
                return (true, true);
            }
            "update_expression" if parent.child_by_field_name("argument") == Some(node) => {
                return (true, true);
            }
            _ => break,
        }
    }
    (true, false)
}

pub(crate) fn observe(
    node: Node,
    src: &str,
    owners: &HashMap<usize, String>,
) -> Option<(Site, bool, bool)> {
    if node.kind() != "member_expression" {
        return None;
    }
    let transparent = |node: Node| {
        matches!(
            node.kind(),
            "parenthesized_expression" | "non_null_expression"
        )
    };
    let mut target = node;
    while let Some(wrapper) = target.parent().filter(|node| transparent(*node)) {
        target = wrapper;
    }
    if semantic::is_call_target(target) {
        return None;
    }
    let property = node.child_by_field_name("property")?;
    let mut object = node.child_by_field_name("object")?;
    while transparent(object) {
        object = object.named_child(0)?;
    }
    let name = field_name(property, src)?;
    let raw_receiver = text(object, src);
    let receiver = if ident_ok(raw_receiver) {
        raw_receiver
    } else {
        "*"
    };
    let mut access = site(name, receiver, line(property), col(property))?;
    if object.kind() == "this"
        && let Some((owner, is_static)) = this_class(object)
        && let Some(qualified) = owners.get(&owner.id())
        && has_member(owner, name, is_static, src)
    {
        access.inference = Some(LOCAL_OWNER.into());
        access.inferred_type = Some(qualified.clone());
    }
    let (reads, writes) = relation_access(node);
    Some((access, reads, writes))
}
