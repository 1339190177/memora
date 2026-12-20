//! Shared Java and Kotlin receiver and field evidence from syntax.
use super::{Family, col, field, ident_ok, line, semantic, site, text, walk::Def};
use crate::{
    graph::Site,
    parse::{ExtractMode, Symbol},
};
use tree_sitter::Node;

pub(crate) mod index;
pub(crate) const RECEIVER_TYPE: &str = "jvm_receiver_type";
pub(crate) const INITIALIZER_TYPE: &str = "jvm_initializer_type";

pub(crate) fn package_name(root: Node, src: &str) -> Option<String> {
    let Some(package) =
        children(root).find(|node| matches!(node.kind(), "package_declaration" | "package_header"))
    else {
        return Some(String::new());
    };
    let name = children(package).find(|node| {
        matches!(
            node.kind(),
            "identifier" | "scoped_identifier" | "qualified_identifier" | "qualified_name"
        )
    })?;
    dotted(text(name, src))
}

fn children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    (0..node.named_child_count())
        .filter_map(move |i| node.named_child(i))
        .filter(|child| !child.is_extra())
}

fn dotted(raw: &str) -> Option<String> {
    let mut parts = raw.split('.').map(str::trim);
    if !parts.clone().all(ident_ok) {
        return None;
    }
    let first = parts.next()?;
    Some(parts.fold(first.to_owned(), |mut path, part| {
        path.push('.');
        path.push_str(part);
        path
    }))
}

pub(super) fn declared_type(mut node: Node<'_>, src: &str) -> Option<String> {
    for _ in 0..12 {
        match node.kind() {
            "generic_type" | "nullable_type" | "parenthesized_type" => {
                node = children(node).next()?;
            }
            "user_type" => {
                let names = children(node)
                    .filter(|child| child.kind() == "identifier")
                    .map(|child| text(child, src))
                    .collect::<Vec<_>>();
                return dotted(&names.join("."));
            }
            "type_identifier" | "scoped_type_identifier" | "qualified_type" | "identifier" => {
                return dotted(text(node, src));
            }
            _ => return None,
        }
    }
    None
}

fn named_child<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    children(node).find(|child| child.kind() == kind)
}

fn kotlin_name(node: Node<'_>) -> Option<Node<'_>> {
    node.child_by_field_name("name")
        .or_else(|| named_child(node, "identifier"))
}

fn kotlin_property(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| matches!(child.kind(), "val" | "var"))
}

pub(super) fn property_definition<'a>(
    family: Family,
    node: Node<'a>,
    src: &'a str,
) -> Option<Def<'a>> {
    let name_node = match (family, node.kind()) {
        (Family::Java | Family::Groovy, "variable_declarator")
            if matches!(
                node.parent()?.kind(),
                "field_declaration" | "constant_declaration"
            ) =>
        {
            node.child_by_field_name("name")?
        }
        (Family::Kotlin, "property_declaration") if node.parent()?.kind() == "class_body" => {
            kotlin_name(named_child(node, "variable_declaration")?)?
        }
        (Family::Kotlin, "class_parameter") if kotlin_property(node) => kotlin_name(node)?,
        _ => return None,
    };
    let name = text(name_node, src);
    ident_ok(name).then(|| Def {
        kind: "field",
        name_node,
        name: name.to_owned(),
        owner: None,
    })
}

pub(super) fn java_declaration<'a>(node: Node<'a>, def: &Def<'a>) -> Node<'a> {
    if def.kind == "field" {
        node.parent().unwrap_or(node)
    } else {
        node
    }
}

#[derive(Clone, Copy)]
enum Binding<'a> {
    Typed(Node<'a>),
    Initializer(Node<'a>),
    Other,
}

fn kotlin_type(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let has_type = node.children(&mut cursor).any(|child| child.kind() == ":");
    has_type
        .then(|| children(node).find(|child| child.kind().ends_with("_type")))
        .flatten()
}

fn binding<'a>(family: Family, node: Node<'a>, name: &str, src: &str) -> Option<Binding<'a>> {
    let matches_name = |node| kotlin_name(node).is_some_and(|id| text(id, src) == name);
    match (family, node.kind()) {
        (Family::Java, "local_variable_declaration" | "field_declaration") => {
            let mut cursor = node.walk();
            let declarator = node
                .children_by_field_name("declarator", &mut cursor)
                .find(|declarator| matches_name(*declarator))?;
            let ty = node.child_by_field_name("type")?;
            if text(ty, src) == "var" {
                Some(
                    declarator
                        .child_by_field_name("value")
                        .map_or(Binding::Other, Binding::Initializer),
                )
            } else if declarator.child_by_field_name("dimensions").is_some() {
                Some(Binding::Other)
            } else {
                Some(Binding::Typed(ty))
            }
        }
        (Family::Java, "formal_parameter" | "catch_formal_parameter" | "spread_parameter")
            if matches_name(node) =>
        {
            Some(
                if node.kind() != "spread_parameter"
                    && node.child_by_field_name("dimensions").is_none()
                {
                    node.child_by_field_name("type")
                        .map_or(Binding::Other, Binding::Typed)
                } else {
                    Binding::Other
                },
            )
        }
        (Family::Kotlin, "property_declaration") => {
            if let Some(variable) = named_child(node, "variable_declaration") {
                if !matches_name(variable) {
                    return None;
                }
                Some(if let Some(ty) = kotlin_type(variable) {
                    Binding::Typed(ty)
                } else if let Some(value) =
                    children(node).skip_while(|child| *child != variable).nth(1)
                {
                    Binding::Initializer(value)
                } else {
                    Binding::Other
                })
            } else if named_child(node, "multi_variable_declaration")
                .is_some_and(|pattern| children(pattern).any(matches_name))
            {
                Some(Binding::Other)
            } else {
                None
            }
        }
        (Family::Kotlin, "parameter" | "class_parameter" | "variable_declaration")
            if matches_name(node) =>
        {
            Some(kotlin_type(node).map_or(Binding::Other, Binding::Typed))
        }
        (Family::Kotlin, "function_declaration" | "object_declaration") if matches_name(node) => {
            Some(Binding::Other)
        }
        _ => None,
    }
}

fn lexical_binding<'a>(
    family: Family,
    mut node: Node<'a>,
    name: &str,
    src: &str,
) -> Option<Binding<'a>> {
    let mut remaining = 512;
    while let Some(parent) = node.parent() {
        let declarations = match parent.kind() {
            "block" | "constructor_body" | "for_statement" => {
                let mut sibling = node.prev_named_sibling();
                while let Some(previous) = sibling {
                    if remaining == 0 {
                        return Some(Binding::Other);
                    }
                    remaining -= 1;
                    if let Some(found) = binding(family, previous, name, src) {
                        return Some(found);
                    }
                    sibling = previous.prev_named_sibling();
                }
                None
            }
            "method_declaration"
            | "constructor_declaration"
            | "lambda_expression"
            | "catch_clause" => parent
                .child_by_field_name("parameters")
                .or_else(|| named_child(parent, "catch_formal_parameter")),
            "function_declaration" | "secondary_constructor" => {
                named_child(parent, "function_value_parameters")
            }
            "lambda_literal" => {
                if let Some(params) = named_child(parent, "lambda_parameters") {
                    if let Some(found) =
                        children(params).find_map(|p| binding(family, p, name, src))
                    {
                        return Some(found);
                    }
                } else if name == "it" {
                    return Some(Binding::Other);
                }
                None
            }
            "enhanced_for_statement" if field(parent, "name", src) == Some(name) => {
                return Some(Binding::Other);
            }
            "class_body" | "interface_body" | "enum_body" | "program" | "source_file" => {
                return None;
            }
            _ => None,
        };
        if let Some(declarations) = declarations
            && let Some(found) = binding(family, declarations, name, src).or_else(|| {
                children(declarations).find_map(|param| {
                    if param.kind() == "identifier" && text(param, src) == name {
                        Some(Binding::Other)
                    } else {
                        binding(family, param, name, src)
                    }
                })
            })
        {
            return Some(found);
        }
        node = parent;
    }
    None
}

fn constructed_type(family: Family, node: Node<'_>, src: &str) -> Option<String> {
    match (family, node.kind()) {
        (Family::Java, "object_creation_expression") => {
            declared_type(node.child_by_field_name("type")?, src)
        }
        (Family::Kotlin, "call_expression") => {
            let callee = children(node)
                .next()
                .filter(|node| node.kind() == "identifier")?;
            let name = text(callee, src);
            kotlin_constructor(node, name, src).then(|| name.to_owned())
        }
        _ => None,
    }
}

pub(super) fn kotlin_constructor(node: Node<'_>, name: &str, src: &str) -> bool {
    ident_ok(name)
        && lexical_binding(Family::Kotlin, node, name, src).is_none()
        && !enclosing_field(Family::Kotlin, node, name, src)
}

fn receiver_type(family: Family, operand: Node<'_>, src: &str) -> Option<(String, &'static str)> {
    let expression = match operand.kind() {
        "parenthesized_expression" => children(operand).next()?,
        _ => operand,
    };
    let initializer = if expression.kind() == "identifier" {
        match lexical_binding(family, expression, text(expression, src), src)? {
            Binding::Typed(ty) => return Some((declared_type(ty, src)?, RECEIVER_TYPE)),
            Binding::Initializer(value) => value,
            Binding::Other => return None,
        }
    } else {
        expression
    };
    Some((
        constructed_type(family, initializer, src)?,
        if family == Family::Kotlin {
            INITIALIZER_TYPE
        } else {
            RECEIVER_TYPE
        },
    ))
}

pub(super) fn typed_call(
    family: Family,
    operand: Option<Node<'_>>,
    src: &str,
    mode: ExtractMode,
    mut site: Site,
) -> Site {
    if let Some((ty, inference)) = operand.and_then(|operand| receiver_type(family, operand, src)) {
        if mode == ExtractMode::Fast {
            site.receiver.clone_from(&ty);
        }
        site.inference = Some(inference.into());
        site.inferred_type = Some(ty);
    }
    site
}

fn enclosing_field(family: Family, node: Node<'_>, name: &str, src: &str) -> bool {
    let Some(class) = std::iter::successors(node.parent(), |node| node.parent()).find(|node| {
        matches!(
            node.kind(),
            "class_declaration"
                | "record_declaration"
                | "object_declaration"
                | "companion_object"
                | "interface_declaration"
                | "enum_declaration"
        )
    }) else {
        return false;
    };
    let matches = |node| property_definition(family, node, src).is_some_and(|def| def.name == name);
    named_child(class, "class_body").is_some_and(|body| {
        children(body).any(|member| {
            matches(member)
                || (family == Family::Java
                    && matches!(member.kind(), "field_declaration" | "constant_declaration")
                    && children(member).any(matches))
        })
    }) || named_child(class, "primary_constructor")
        .and_then(|constructor| named_child(constructor, "class_parameters"))
        .is_some_and(|params| children(params).any(matches))
}

fn value_use(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        matches!(
            parent.kind(),
            "binary_expression"
                | "return_statement"
                | "return_expression"
                | "argument_list"
                | "value_argument"
                | "assignment_expression"
                | "assignment"
                | "update_expression"
                | "unary_expression"
                | "parenthesized_expression"
                | "variable_declarator"
                | "function_body"
        ) && parent.child_by_field_name("name") != Some(node)
    })
}

pub(super) fn observe_field(family: Family, node: Node<'_>, src: &str, symbol: &mut Symbol) {
    if symbol.kind != "function" {
        return;
    }
    let (name, operand) = match (family, node.kind()) {
        (Family::Java, "field_access") => (
            node.child_by_field_name("field"),
            node.child_by_field_name("object"),
        ),
        (Family::Kotlin, "navigation_expression")
            if !node.parent().is_some_and(|parent| {
                parent.kind() == "call_expression" && children(parent).next() == Some(node)
            }) =>
        {
            (children(node).last(), children(node).next())
        }
        (_, "identifier") if value_use(node) => (Some(node), None),
        _ => return,
    };
    let Some(name) = name.filter(|name| ident_ok(text(*name, src))) else {
        return;
    };
    let field_name = text(name, src);
    let (receiver, ty, inference) = if let Some(operand) = operand {
        if matches!(operand.kind(), "this" | "this_expression") {
            if text(operand, src) != "this" {
                return;
            }
            ("this", None, None)
        } else {
            let Some((ty, inference)) = receiver_type(family, operand, src) else {
                return;
            };
            let receiver = text(operand, src);
            (
                if ident_ok(receiver) { receiver } else { "*" },
                Some(ty),
                Some(inference.into()),
            )
        }
    } else {
        if lexical_binding(family, node, field_name, src).is_some()
            || !enclosing_field(family, node, field_name, src)
        {
            return;
        }
        ("this", None, None)
    };
    let Some(mut access) = site(field_name, receiver, line(name), col(name)) else {
        return;
    };
    access.inferred_type = ty;
    access.inference = inference;
    let parent = node.parent();
    let update = parent.is_some_and(|parent| {
        parent.kind() == "update_expression"
            || (parent.kind() == "unary_expression"
                && field(parent, "operator", src).is_some_and(|op| matches!(op, "++" | "--")))
    });
    let writes = update || semantic::is_assignment_lhs(node);
    let compound = writes
        && parent
            .and_then(|parent| field(parent, "operator", src))
            .is_some_and(|op| op != "=");
    semantic::push_field_site(symbol, access, !writes || update || compound, writes);
}
