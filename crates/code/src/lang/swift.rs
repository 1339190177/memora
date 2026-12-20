//! Swift declarations, extension scopes, and statically identifiable receivers.
use super::qualified::in_scope;
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::path::Path;
use tree_sitter::Node;

pub(super) const CONSTRUCTOR: &str = "swift_constructor";

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract(
        &Spec {
            family: Family::Swift,
            definition,
            owner: |node: Node, src: &str, _: &str| extension_type(node, src),
            call,
            imports,
        },
        root,
        src,
        mode,
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    if node.kind() == "pattern" {
        let property = node.parent()?;
        let kind = property_kind(property)?;
        let mut cursor = property.walk();
        let mut names = property.children_by_field_name("name", &mut cursor);
        let first = names.next()?;
        let second = names.next()?;
        if node != first && node != second && !names.any(|name| name == node) {
            return None;
        }
        let name_node = node.child_by_field_name("bound_identifier")?;
        return Some(Def {
            kind,
            name_node,
            name: spelling(name_node, src)?.into(),
            owner: None,
        });
    }
    let kind = match node.kind() {
        "class_declaration" => match field(node, "declaration_kind", src)? {
            "extension" => return None,
            "enum" => "enum",
            _ => "type",
        },
        "protocol_declaration" => "interface",
        "function_declaration" | "protocol_function_declaration" | "init_declaration" => "function",
        "property_declaration" | "protocol_property_declaration" => {
            let mut cursor = node.walk();
            if node
                .children_by_field_name("name", &mut cursor)
                .nth(1)
                .is_some()
            {
                return None;
            }
            property_kind(node)?
        }
        "typealias_declaration" => "alias",
        _ => return None,
    };
    let name = node.child_by_field_name("name")?;
    let name_node = if name.kind() == "pattern" {
        name.child_by_field_name("bound_identifier")
            .or_else(|| name.named_child(0))?
    } else {
        name
    };
    let name = spelling(name_node, src)?;
    Some(Def {
        kind,
        name_node,
        name: name.into(),
        owner: None,
    })
}

fn property_kind(node: Node) -> Option<&'static str> {
    if !matches!(
        node.kind(),
        "property_declaration" | "protocol_property_declaration"
    ) {
        return None;
    }
    match node.parent()?.kind() {
        "class_body" | "enum_class_body" | "protocol_body" => Some("field"),
        "source_file" => Some("variable"),
        _ => None,
    }
}

fn spelling<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    let raw = text(node, src);
    let name = raw
        .strip_prefix('`')
        .and_then(|name| name.strip_suffix('`'))
        .unwrap_or(raw);
    ident_ok(name).then_some(name)
}

fn extension_type(node: Node, src: &str) -> Option<String> {
    if node.kind() != "class_declaration"
        || field(node, "declaration_kind", src) != Some("extension")
    {
        return None;
    }
    type_path(node.child_by_field_name("name")?, src)
}

fn type_path(mut node: Node, src: &str) -> Option<String> {
    for _ in 0..12 {
        match node.kind() {
            "simple_identifier" | "type_identifier" => {
                return spelling(node, src).map(str::to_owned);
            }
            "user_type" => {
                let mut cursor = node.walk();
                let names = node
                    .named_children(&mut cursor)
                    .filter(|part| part.kind() == "type_identifier")
                    .map(|part| spelling(part, src))
                    .collect::<Option<Vec<_>>>()?;
                return (!names.is_empty()).then(|| names.join("::"));
            }
            "optional_type" | "existential_type" | "tuple_type_item" => {
                node = node.named_child(0)?;
            }
            "tuple_type" if node.named_child_count() == 1 => node = node.named_child(0)?,
            _ => return None,
        }
    }
    None
}

fn member_scope(node: Node, src: &str) -> Option<String> {
    let mut current = node.parent();
    let mut names = Vec::new();
    while let Some(parent) = current {
        if let Some(extension) = extension_type(parent, src) {
            names.push(extension);
            break;
        }
        if matches!(parent.kind(), "class_declaration" | "protocol_declaration") {
            names.push(type_path(parent.child_by_field_name("name")?, src)?);
        }
        current = parent.parent();
    }
    (!names.is_empty()).then(|| names.into_iter().rev().collect::<Vec<_>>().join("::"))
}

fn is_type_spelling(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn member(node: Node) -> Option<(Node, Node)> {
    let target = node.child_by_field_name("target")?;
    let suffix = node
        .child_by_field_name("suffix")?
        .child_by_field_name("suffix")?;
    Some((target, suffix))
}

/// Parse a call through a constant type spelling, including a nested type.
fn constructor<'tree>(node: Node<'tree>, src: &str) -> Option<(Node<'tree>, String)> {
    if node.kind() == "constructor_expression" {
        let name = node.child_by_field_name("constructed_type")?;
        return Some((name, type_path(name, src)?));
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let name = node.named_child(0)?;
    if name.kind() == "simple_identifier" {
        let value = spelling(name, src)?;
        if value == "Self" {
            return Some((name, member_scope(node, src)?));
        }
        if is_type_spelling(value) && matches!(binding(node, value, src, false), Binding::Unbound) {
            return Some((name, value.into()));
        }
    } else if name.kind() == "navigation_expression" {
        let (target, suffix) = member(name)?;
        let tail = spelling(suffix, src)?;
        let (head, base) = type_receiver(target, node, src)?;
        if is_type_spelling(tail) {
            return Some((suffix, in_scope(&base, tail)));
        }
        if tail == "init" {
            return Some((head, base));
        }
    }
    None
}

fn type_receiver<'a>(node: Node<'a>, at: Node<'a>, src: &str) -> Option<(Node<'a>, String)> {
    match node.kind() {
        "simple_identifier" => {
            let name = spelling(node, src)?;
            if name == "Self" {
                return Some((node, member_scope(at, src)?));
            }
            (is_type_spelling(name) && matches!(binding(at, name, src, false), Binding::Unbound))
                .then(|| (node, name.to_owned()))
        }
        "navigation_expression" => {
            let (base, tail) = member(node)?;
            let name = spelling(tail, src)?;
            if !is_type_spelling(name) {
                return None;
            }
            let (_, base) = type_receiver(base, at, src)?;
            Some((tail, in_scope(&base, name)))
        }
        _ => None,
    }
}

fn call(node: Node, src: &str) -> Option<Site> {
    if let Some((name_node, qualified)) = constructor(node, src) {
        let (scope, name) = qualified.rsplit_once("::").unwrap_or(("", &qualified));
        let mut call = site(name, scope, line(name_node), col(name_node))?;
        call.inference = Some(CONSTRUCTOR.into());
        return Some(call);
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node.named_child(0)?;
    if function.kind() == "simple_identifier" {
        let name = spelling(function, src)?;
        if !matches!(binding(node, name, src, false), Binding::Unbound) {
            return None;
        }
        return site(name, "", line(function), col(function));
    }
    let (receiver, method) = member(function)?;
    let name = spelling(method, src)?;
    let scope = match receiver.kind() {
        "self_expression" => member_scope(node, src)?,
        "simple_identifier" => {
            let value = spelling(receiver, src)?;
            match binding(node, value, src, true) {
                Binding::Typed(scope) => scope,
                Binding::Hidden => return None,
                Binding::Unbound => match member_property(node, value, src) {
                    Some(Binding::Typed(scope)) => scope,
                    Some(_) => return None,
                    None => type_receiver(receiver, node, src)?.1,
                },
            }
        }
        "call_expression" | "constructor_expression" => constructor(receiver, src)?.1,
        "navigation_expression" => {
            let (base, property) = member(receiver)?;
            if base.kind() == "self_expression" {
                let Binding::Typed(scope) = member_property(node, spelling(property, src)?, src)?
                else {
                    return None;
                };
                scope
            } else {
                type_receiver(receiver, node, src)?.1
            }
        }
        _ => return None,
    };
    site(name, &scope, line(method), col(method))
}

enum Binding {
    Unbound,
    Hidden,
    Typed(String),
}

fn binding(at: Node, name: &str, src: &str, infer_type: bool) -> Binding {
    let mut statement = at;
    let mut budget = 256;
    while let Some(parent) = statement.parent() {
        match parent.kind() {
            "statements" => {
                let mut prior = statement.prev_named_sibling();
                while let Some(node) = prior {
                    if budget == 0 {
                        return Binding::Hidden;
                    }
                    budget -= 1;
                    if node.kind() == "guard_statement" && condition_binds(node, name, src) {
                        return Binding::Hidden;
                    }
                    if let Some(value) = local_binding(node, name, src, infer_type) {
                        return value;
                    }
                    prior = node.prev_named_sibling();
                }
            }
            "function_declaration" | "init_declaration" => {
                let value = parameter(parent, name, src);
                if !matches!(value, Binding::Unbound) {
                    return value;
                }
            }
            "if_statement" | "while_statement"
                if statement.kind() == "statements" && condition_binds(parent, name, src) =>
            {
                let mut prior = statement.prev_sibling();
                let mut in_else = false;
                while let Some(sibling) = prior {
                    if sibling.kind() == "else" {
                        in_else = true;
                        break;
                    }
                    prior = sibling.prev_sibling();
                }
                if !in_else {
                    return Binding::Hidden;
                }
            }
            "lambda_literal" | "for_statement" | "catch_block" => return Binding::Hidden,
            _ => {}
        }
        statement = parent;
    }
    Binding::Unbound
}

fn condition_binds(node: Node, name: &str, src: &str) -> bool {
    let mut cursor = node.walk();
    if node
        .children_by_field_name("bound_identifier", &mut cursor)
        .any(|node| spelling(node, src) == Some(name))
    {
        return true;
    }
    node.children_by_field_name("condition", &mut cursor)
        .filter(|node| node.kind() == "pattern")
        .any(|node| pattern_binds(node, name, src))
}

fn pattern_binds(node: Node, name: &str, src: &str) -> bool {
    let mut patterns = vec![node];
    while let Some(pattern) = patterns.pop() {
        if pattern
            .child_by_field_name("bound_identifier")
            .and_then(|node| spelling(node, src))
            == Some(name)
        {
            return true;
        }
        let mut cursor = pattern.walk();
        patterns.extend(
            pattern
                .named_children(&mut cursor)
                .filter(|node| node.kind() == "pattern"),
        );
    }
    false
}

fn local_binding(node: Node, name: &str, src: &str, infer_type: bool) -> Option<Binding> {
    if node.kind() != "property_declaration" {
        return None;
    }
    let mut cursor = node.walk();
    let mut names = node.children_by_field_name("name", &mut cursor);
    let first = names.next()?;
    let named = |node: Node| {
        node.child_by_field_name("bound_identifier")
            .and_then(|name| spelling(name, src))
            == Some(name)
    };
    if let Some(second) = names.next() {
        return (named(first) || named(second) || names.any(named)).then_some(Binding::Hidden);
    }
    if !named(first) {
        return None;
    }
    if !infer_type {
        return Some(Binding::Hidden);
    }
    let mut cursor = node.walk();
    if let Some(annotation) = node
        .named_children(&mut cursor)
        .find(|node| node.kind() == "type_annotation")
    {
        return Some(
            annotation
                .named_child(0)
                .and_then(|node| type_path(node, src))
                .map_or(Binding::Hidden, Binding::Typed),
        );
    }
    Some(
        node.child_by_field_name("value")
            .and_then(|initializer| constructor(initializer, src))
            .map_or(Binding::Hidden, |(_, scope)| Binding::Typed(scope)),
    )
}

fn parameter(function: Node, name: &str, src: &str) -> Binding {
    let mut cursor = function.walk();
    for node in function
        .named_children(&mut cursor)
        .filter(|node| node.kind() == "parameter")
    {
        let Some(local) = node.child_by_field_name("name") else {
            continue;
        };
        if local.kind() != "simple_identifier" || spelling(local, src) != Some(name) {
            continue;
        }
        let mut cursor = node.walk();
        return node
            .named_children(&mut cursor)
            .filter(|node| node.start_byte() >= local.end_byte())
            .find_map(|node| type_path(node, src))
            .map_or(Binding::Hidden, Binding::Typed);
    }
    Binding::Unbound
}

fn member_property(at: Node, name: &str, src: &str) -> Option<Binding> {
    let mut owner = at.parent();
    while let Some(node) = owner {
        if matches!(node.kind(), "class_declaration" | "protocol_declaration") {
            let body = node.child_by_field_name("body")?;
            let mut cursor = body.walk();
            let mut matches = body
                .named_children(&mut cursor)
                .filter_map(|property| local_binding(property, name, src, true));
            let first = matches.next()?;
            return if matches.next().is_some() {
                Some(Binding::Hidden)
            } else {
                Some(first)
            };
        }
        owner = node.parent();
    }
    None
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    let mut cursor = root.walk();
    for node in root
        .named_children(&mut cursor)
        .filter(|node| node.kind() == "import_declaration")
    {
        let mut cursor = node.walk();
        let Some(path) = node
            .named_children(&mut cursor)
            .find(|node| node.kind() == "identifier")
        else {
            continue;
        };
        let mut cursor = path.walk();
        let parts = path
            .named_children(&mut cursor)
            .map(|node| spelling(node, src))
            .collect::<Option<Vec<_>>>();
        if let Some((module, names)) = parts.as_deref().and_then(|parts| parts.split_first()) {
            let name = names.last().copied().unwrap_or("*");
            walk::bind_import(
                &mut imports,
                node,
                module,
                name,
                names.last().copied().unwrap_or(module),
            );
        }
    }
    imports
}

pub(super) fn target_directory(path: &Path) -> &Path {
    let directory = path.parent().unwrap_or(Path::new(""));
    directory
        .ancestors()
        .find(|path| {
            path.parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, "Sources" | "Tests"))
        })
        .unwrap_or(directory)
}

pub(super) fn resolve_target<T>(
    caller: &str,
    receiver: &str,
    name: &str,
    construct: bool,
    lookup: impl Fn(&str, bool) -> Option<Option<T>>,
) -> Option<T> {
    if receiver.is_empty() || construct {
        return lookup_lexical(caller, &in_scope(receiver, name), |qualified| {
            if construct && lookup(qualified, false).is_some() {
                return Some(None);
            }
            lookup(qualified, construct)
        })
        .flatten();
    }

    lookup_lexical(caller, receiver, |qualified| {
        let method = || lookup(&in_scope(qualified, name), false);
        match lookup(qualified, true) {
            // A visible receiver type shadows outer types with the same name.
            Some(Some(_)) => Some(method().flatten()),
            Some(None) => Some(None),
            // A local extension can define a method on an external type.
            None => method(),
        }
    })
    .flatten()
}

fn lookup_lexical<T>(caller: &str, name: &str, lookup: impl Fn(&str) -> Option<T>) -> Option<T> {
    let mut prefix = caller;
    while !prefix.is_empty() {
        if let Some(found) = lookup(&in_scope(prefix, name)) {
            return Some(found);
        }
        prefix = prefix.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
    lookup(name)
}
