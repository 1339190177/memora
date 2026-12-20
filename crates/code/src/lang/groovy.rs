//! Groovy declarations and calls backed by an explicit receiver type.
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, jvm, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_facts(
        &Spec {
            family: Family::Groovy,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, mode),
            imports,
        },
        root,
        src,
        mode,
        jvm::java_declaration,
        |_, _, _| {},
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_declaration" | "record_declaration" => "type",
        "interface_declaration" | "trait_declaration" | "annotation_type_declaration" => {
            "interface"
        }
        "enum_declaration" => "enum",
        "method_declaration" | "constructor_declaration" => "function",
        _ => return jvm::property_definition(Family::Groovy, node, src),
    };
    let (name_node, name) = walk::name_field(node, src)?;
    Some(Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn call(node: Node, src: &str, mode: ExtractMode) -> Option<Site> {
    if !matches!(
        node.kind(),
        "object_creation_expression" | "method_invocation"
    ) || inside_closure(node)
    {
        return None;
    }
    if node.kind() == "object_creation_expression" {
        let ty = constructor_type(node, src)?;
        return site(&ty, "", line(node), col(node));
    }
    let function = node.child_by_field_name("function")?;
    let receiver = function.child_by_field_name("object")?;
    let name = match function.kind() {
        "field_access" => function.child_by_field_name("field")?,
        "safe_navigation_expression" => function.child_by_field_name("property")?,
        _ => return None,
    };
    let name_text = text(name, src);
    if name.kind() != "identifier" || !ident_ok(name_text) {
        return None;
    }
    let ty = match receiver.kind() {
        "identifier" if text(receiver, src) == "this" => "this".to_owned(),
        "identifier" => local_receiver_type(node, text(receiver, src), src)?,
        "object_creation_expression" => constructor_type(receiver, src)?,
        _ => return None,
    };
    let receiver = if mode == ExtractMode::Fast || receiver.kind() != "identifier" {
        &ty
    } else {
        text(receiver, src)
    };
    let mut call = site(name_text, receiver, line(name), col(name))?;
    call.inference = Some(jvm::RECEIVER_TYPE.into());
    call.inferred_type = Some(ty);
    Some(call)
}

fn inside_closure(node: Node) -> bool {
    for parent in std::iter::successors(node.parent(), |node| node.parent()) {
        match parent.kind() {
            "closure" | "lambda_expression" => return true,
            "method_declaration" | "constructor_declaration" | "class_body" => break,
            _ => {}
        }
    }
    false
}

fn constructor_type(node: Node, src: &str) -> Option<String> {
    if node.kind() != "object_creation_expression" || node.has_error() {
        return None;
    }
    jvm::declared_type(node.child_by_field_name("type")?, src)
}

fn local_receiver_type(mut statement: Node, name: &str, src: &str) -> Option<String> {
    // Infer within a single block. Any potentially reaching write to this
    // binding invalidates the initializer or parameter type evidence.
    let block = loop {
        let parent = statement.parent()?;
        match parent.kind() {
            "block" | "constructor_body" => break parent,
            "closure" | "lambda_expression" | "method_declaration" | "class_body"
            | "source_file" => {
                return None;
            }
            _ => statement = parent,
        }
    };
    let mut budget = 512;
    if may_write(statement, name, src, &mut budget) {
        return None;
    }
    let mut sibling = statement.prev_named_sibling();
    while let Some(previous) = sibling {
        if may_write(previous, name, src, &mut budget) {
            return None;
        }
        if previous.kind() == "local_variable_declaration" {
            let mut cursor = previous.walk();
            if let Some(local) = previous.named_children(&mut cursor).find(|node| {
                node.kind() == "variable_declarator" && field(*node, "name", src) == Some(name)
            }) {
                if previous.has_error() || local.child_by_field_name("dimensions").is_some() {
                    return None;
                }
                return if let Some(ty) = previous.child_by_field_name("type") {
                    jvm::declared_type(ty, src)
                } else {
                    constructor_type(local.child_by_field_name("value")?, src)
                };
            }
        }
        sibling = previous.prev_named_sibling();
    }
    let owner = block.parent()?;
    if owner.child_by_field_name("body") != Some(block)
        || !matches!(
            owner.kind(),
            "method_declaration" | "constructor_declaration"
        )
    {
        return None;
    }
    let parameters = owner.child_by_field_name("parameters")?;
    let mut cursor = parameters.walk();
    let parameter = parameters.named_children(&mut cursor).find(|node| {
        node.kind() == "formal_parameter" && field(*node, "name", src) == Some(name)
    })?;
    jvm::declared_type(parameter.child_by_field_name("type")?, src)
}

fn may_write(node: Node, name: &str, src: &str, budget: &mut usize) -> bool {
    let mut pending = vec![(node, false)];
    while let Some((node, mut lhs)) = pending.pop() {
        if *budget == 0 || node.is_error() || node.is_missing() {
            return true;
        }
        *budget -= 1;
        match node.kind() {
            "assignment_expression" => {
                let Some(target) = node.child_by_field_name("left") else {
                    return true;
                };
                pending.push((target, true));
                if let Some(value) = node.child_by_field_name("right") {
                    pending.push((value, false));
                }
                continue;
            }
            "multi_assignment_expression" => {
                let mut cursor = node.walk();
                if node
                    .children_by_field_name("name", &mut cursor)
                    .any(|target| text(target, src) == name)
                {
                    return true;
                }
            }
            "update_expression" | "unary_update_expression" => lhs = true,
            "multi_assignment_declaration" => {
                let mut cursor = node.walk();
                if node.named_children(&mut cursor).any(|target| {
                    matches!(target.kind(), "variable_declarator" | "rest_declarator")
                        && field(target, "name", src) == Some(name)
                }) {
                    return true;
                }
            }
            "identifier" if lhs && text(node, src) == name => return true,
            _ => {}
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor).map(|node| (node, lhs)));
    }
    false
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.kind() != "import_declaration" || node.has_error() {
            continue;
        }
        let Some(name) = field(node, "name", src) else {
            continue;
        };
        let mut cursor = node.walk();
        if node
            .children(&mut cursor)
            .any(|child| child.kind() == "static")
        {
            continue;
        }
        let normalized = name.split('.').map(str::trim).collect::<Vec<_>>();
        if !normalized.iter().all(|name| ident_ok(name)) {
            continue;
        }
        let normalized = normalized.join(".");
        if node.children(&mut cursor).any(|child| child.kind() == ".*") {
            walk::bind_import(&mut out, node, &normalized, "*", "*");
        } else if let Some((module, original)) = normalized.rsplit_once('.') {
            let local = field(node, "alias", src).unwrap_or(original);
            if ident_ok(local) {
                walk::bind_import(&mut out, node, module, original, local);
            }
        }
    }
    out
}
