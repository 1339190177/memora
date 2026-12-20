//! Zig declarations and statically scoped calls and type uses.
use super::qualified::{in_scope, lookup_lexical};
use super::semantic::TypeRelation;
use super::walk::{self, Def, Spec};
use super::{Family, col, ident_ok, line, site, text};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::path::Path;
use tree_sitter::Node;

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_types(
        &Spec {
            family: Family::Zig,
            definition,
            owner: |_: Node<'_>, _: &str, _: &str| None,
            call,
            imports,
        },
        root,
        src,
        mode,
        type_use,
    )
}

fn children(node: Node<'_>) -> impl DoubleEndedIterator<Item = Node<'_>> {
    (0..node.named_child_count())
        .filter_map(move |index| node.named_child(index).filter(|child| !child.is_extra()))
}

fn variable_name(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() != "variable_declaration" {
        return None;
    }
    let mut cursor = node.walk();
    let mut all = node.children(&mut cursor).filter(|child| !child.is_extra());
    all.find(|child| matches!(child.kind(), "const" | "var"))?;
    all.next().filter(|child| child.kind() == "identifier")
}

fn value(node: Node<'_>) -> Option<Node<'_>> {
    let equal = node
        .children(&mut node.walk())
        .find(|child| child.kind() == "=")?;
    let mut next = equal.next_named_sibling();
    while let Some(candidate) = next {
        if !candidate.is_extra() {
            return Some(candidate);
        }
        next = candidate.next_named_sibling();
    }
    None
}

fn container(node: Node<'_>) -> Option<&'static str> {
    match node.kind() {
        "struct_declaration" | "union_declaration" | "opaque_declaration" => Some("type"),
        "enum_declaration" => Some("enum"),
        _ => None,
    }
}

pub(super) fn container_body(node: Node<'_>) -> Option<Node<'_>> {
    variable_name(node)?;
    let declaration = value(node)?;
    container(declaration)?;
    declaration
        .children(&mut declaration.walk())
        .find(|child| child.kind() == "{")
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let (kind, name_node) = match node.kind() {
        "variable_declaration" => (container(value(node)?)?, variable_name(node)?),
        "function_declaration" => ("function", node.child_by_field_name("name")?),
        "container_field" if node.parent().and_then(container).is_some() => {
            ("field", node.child_by_field_name("name")?)
        }
        _ => return None,
    };
    let name = text(name_node, src);
    (name_node.kind() == "identifier" && ident_ok(name)).then(|| Def {
        kind,
        name_node,
        name: name.to_owned(),
        owner: None,
    })
}

fn import_literal<'a>(node: Node<'_>, src: &'a str) -> Option<&'a str> {
    if node.kind() != "builtin_function" || text(node.named_child(0)?, src) != "@import" {
        return None;
    }
    let mut args = children(node.named_child(1)?);
    let arg = args.next()?;
    if args.next().is_some() || arg.kind() != "string" {
        return None;
    }
    let content = arg.named_child(0)?;
    let path = text(content, src);
    (arg.named_child_count() == 1
        && content.kind() == "string_content"
        && !path.is_empty()
        && !path.contains([':', '\\', '\n', '\r', '\0'])
        && !memora_storage::sensitive(path))
    .then_some(path)
}

fn imports(root: Node<'_>, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(module) = import_literal(node, src) {
            let local = node
                .parent()
                .filter(|parent| value(*parent) == Some(node))
                .and_then(variable_name)
                .map_or("*", |name| text(name, src));
            walk::bind_import(&mut imports, node, module, "*", local);
        }
        stack.extend(children(node));
    }
    imports
}

const UNRESOLVED: &str = "*";
const IMPORT_PREFIX: &str = "@import:";

enum Binding<'a> {
    Value(Node<'a>),
    Parameter(Node<'a>),
    Other,
}

/// Resolve each reference using enclosing Zig blocks and container scopes. A
/// value binding with no known type must still stop lookup of a namesake.
fn binding<'a>(at: Node<'a>, name: &str, src: &str) -> Option<Binding<'a>> {
    let mut child = at;
    let mut budget = 512usize;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "block" | "source_file" | "struct_declaration" | "union_declaration"
            | "enum_declaration" | "opaque_declaration" => {
                let block = parent.kind() == "block";
                for item in children(parent).rev() {
                    if budget == 0 {
                        return Some(Binding::Other);
                    }
                    budget -= 1;
                    if (!block || item.end_byte() <= child.start_byte())
                        && item != child
                        && variable_name(item).is_some_and(|id| text(id, src) == name)
                    {
                        return Some(Binding::Value(item));
                    }
                    if !block
                        && item.kind() == "function_declaration"
                        && item
                            .child_by_field_name("name")
                            .is_some_and(|id| text(id, src) == name)
                    {
                        // A function name is resolved by the qualified index.
                        return None;
                    }
                }
            }
            "function_declaration" if parent.child_by_field_name("body") == Some(child) => {
                let params = children(parent).find(|item| item.kind() == "parameters");
                if let Some(params) = params {
                    for param in children(params) {
                        if param
                            .child_by_field_name("name")
                            .is_some_and(|id| text(id, src) == name)
                        {
                            return Some(Binding::Parameter(param));
                        }
                    }
                }
            }
            "if_expression" | "while_expression" | "for_expression" | "else_clause"
            | "catch_expression" | "switch_case"
                if children(parent)
                    .filter(|node| node.kind() == "payload")
                    .any(|payload| {
                        payload.end_byte() <= child.start_byte()
                            && children(payload).any(|id| text(id, src) == name)
                    }) =>
            {
                return Some(Binding::Other);
            }
            _ => {}
        }
        child = parent;
    }
    None
}

fn unwrap(mut node: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        node = match node.kind() {
            "parenthesized_expression"
            | "nullable_type"
            | "pointer_type"
            | "comptime_type_expression"
            | "struct_initializer"
            | "dereference_expression"
            | "null_coercion_expression" => {
                if node.kind() == "struct_initializer" {
                    children(node).next()?
                } else {
                    children(node).next_back()?
                }
            }
            "error_union_type" => node.child_by_field_name("ok")?,
            _ => return Some(node),
        };
    }
    None
}

fn this_container(node: Node<'_>, src: &str) -> Option<String> {
    let mut current = node;
    let mut names = Vec::new();
    let mut found = false;
    while let Some(parent) = current.parent() {
        if container(parent).is_some() && !found {
            let declaration = parent.parent()?;
            if value(declaration) != Some(parent) || variable_name(declaration).is_none() {
                return None;
            }
            current = parent;
            found = true;
            continue;
        }
        if found
            && matches!(
                parent.kind(),
                "function_declaration" | "variable_declaration"
            )
            && let Some(def) = definition(parent, src)
        {
            names.push(def.name);
        }
        current = parent;
    }
    names.reverse();
    Some(names.join("::"))
}

fn qualified_path(node: Node<'_>, src: &str, depth: usize, use_binding: bool) -> Option<String> {
    if depth >= 12 {
        return None;
    }
    let node = unwrap(node)?;
    match node.kind() {
        "identifier" => {
            let name = text(node, src);
            if !ident_ok(name) {
                return None;
            }
            if use_binding {
                match binding(node, name, src) {
                    Some(Binding::Other) => return None,
                    Some(Binding::Parameter(param)) => {
                        return qualified_path(
                            param.child_by_field_name("type")?,
                            src,
                            depth + 1,
                            false,
                        );
                    }
                    Some(Binding::Value(decl)) => {
                        if let Some(ty) = decl.child_by_field_name("type") {
                            return qualified_path(ty, src, depth + 1, false);
                        }
                        let source = value(decl)?;
                        if container(source).is_some() {
                            return Some(name.to_owned());
                        }
                        if source.kind() == "struct_initializer"
                            || import_literal(source, src).is_some()
                                && decl
                                    .children(&mut decl.walk())
                                    .any(|child| child.kind() == "const")
                        {
                            return qualified_path(source, src, depth + 1, false);
                        }
                        return None;
                    }
                    None => {}
                }
            } else if let Some(bound) = binding(node, name, src) {
                match bound {
                    Binding::Value(decl) if value(decl).and_then(container).is_some() => {}
                    _ => return None,
                }
            }
            Some(name.to_owned())
        }
        "field_expression" => {
            let object = node.child_by_field_name("object")?;
            let member = text(node.child_by_field_name("member")?, src);
            let owner = qualified_path(object, src, depth + 1, true)?;
            ident_ok(member).then(|| {
                if owner.starts_with(IMPORT_PREFIX) && owner.ends_with(':') {
                    format!("{owner}{member}")
                } else {
                    in_scope(&owner, member)
                }
            })
        }
        "builtin_function" => {
            if text(node.named_child(0)?, src) == "@This"
                && children(node.named_child(1)?).next().is_none()
            {
                return this_container(node, src).map(|owner| format!("={owner}"));
            }
            import_literal(node, src).map(|path| format!("{IMPORT_PREFIX}{path}:"))
        }
        _ => None,
    }
}

fn call(node: Node<'_>, src: &str) -> Option<Site> {
    let callee = unwrap(node.child_by_field_name("function")?)?;
    match (node.kind(), callee.kind()) {
        ("call_expression", "identifier") => {
            let name = text(callee, src);
            let receiver = if binding(callee, name, src).is_some() {
                UNRESOLVED
            } else {
                ""
            };
            ident_ok(name)
                .then(|| site(name, receiver, line(callee), col(callee)))
                .flatten()
        }
        ("call_expression", "field_expression") => {
            let member = callee.child_by_field_name("member")?;
            let name = text(member, src);
            let receiver = callee
                .child_by_field_name("object")
                .and_then(|object| qualified_path(object, src, 0, true));
            ident_ok(name)
                .then(|| {
                    site(
                        name,
                        receiver.as_deref().unwrap_or(UNRESOLVED),
                        line(member),
                        col(member),
                    )
                })
                .flatten()
        }
        _ => None,
    }
}

// The grammar stores call arguments directly under the call node. Recognize
// direct parameters and their projections, including the implicit receiver.
pub(crate) fn forwards_parameter(call: Node<'_>, src: &str) -> bool {
    if call.kind() != "call_expression" {
        return false;
    }
    let Some(callee) = call.child_by_field_name("function") else {
        return false;
    };
    let forwards = |mut node| {
        for _ in 0..16 {
            let Some(value) = unwrap(node) else {
                return false;
            };
            match value.kind() {
                "identifier" => {
                    return matches!(
                        binding(value, text(value, src), src),
                        Some(Binding::Parameter(_))
                    );
                }
                "field_expression" | "index_expression" => {
                    let Some(object) = value.child_by_field_name("object") else {
                        return false;
                    };
                    node = object;
                }
                _ => return false,
            }
        }
        false
    };
    callee.child_by_field_name("object").is_some_and(forwards)
        || children(call)
            .filter(|child| *child != callee)
            .any(forwards)
}

fn type_use(node: Node<'_>, src: &str) -> Option<(Site, TypeRelation)> {
    let (ty, relation) = match node.kind() {
        "function_declaration" => (node.child_by_field_name("type")?, TypeRelation::Return),
        "parameter" => (node.child_by_field_name("type")?, TypeRelation::Parameter),
        "container_field" | "variable_declaration" => {
            (node.child_by_field_name("type")?, TypeRelation::Uses)
        }
        "struct_initializer" => (children(node).next()?, TypeRelation::Uses),
        _ => return None,
    };
    let mut leaf = unwrap(ty)?;
    for _ in 0..16 {
        if !matches!(leaf.kind(), "array_type" | "slice_type") {
            break;
        }
        leaf = unwrap(children(leaf).next_back()?)?;
    }
    let path = qualified_path(leaf, src, 0, false)?;
    let (receiver, name) = if let Some(path) = path.strip_prefix('=') {
        ("=", path)
    } else if let Some(import) = path.strip_prefix(IMPORT_PREFIX) {
        let (module, qualified) = import.split_once(':')?;
        let (owner, name) = qualified.rsplit_once("::").unwrap_or(("", qualified));
        return site(
            name,
            &format!("{IMPORT_PREFIX}{module}:{owner}"),
            line(leaf),
            col(leaf),
        )
        .map(|site| (site, relation));
    } else {
        path.rsplit_once("::").unwrap_or(("", &path))
    };
    site(name, receiver, line(leaf), col(leaf)).map(|site| (site, relation))
}

pub(super) fn is_public(signature: &str) -> bool {
    signature
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        == Some("pub")
}

pub(super) fn resolve_target<T>(
    path: &Path,
    caller: &str,
    receiver: &str,
    name: &str,
    is_type: bool,
    local: impl Fn(&str, bool) -> Option<Option<T>>,
    exported: impl Fn(&Path, &str, bool) -> Option<T>,
) -> Option<T> {
    if receiver == UNRESOLVED {
        return None;
    }
    if let Some(import) = receiver.strip_prefix(IMPORT_PREFIX) {
        let (module, owner) = import.split_once(':')?;
        let target = crate::resolve::zig_import(path, module)?;
        let mut container = owner;
        while !container.is_empty() {
            exported(&target, container, true)?;
            container = container.rsplit_once("::").map_or("", |(parent, _)| parent);
        }
        return exported(&target, &in_scope(owner, name), is_type);
    }
    if let Some(owner) = receiver.strip_prefix('=') {
        return local(&in_scope(owner, name), is_type).flatten();
    }
    lookup_lexical(caller, &in_scope(receiver, name), |key| local(key, is_type)).flatten()
}
