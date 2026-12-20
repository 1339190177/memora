//! Second-pass semantic edges: type uses, implements/extends, field reads and
//! name-based test links. Call edges stay on the existing walker.
use super::{Family, ident_ok, line, primitive, site, text, type_name};
use crate::{graph::Site, parse::Symbol};
use tree_sitter::Node;

pub fn attach(family: Family, root: Node, src: &str, symbols: &mut [Symbol]) {
    if symbols.is_empty() {
        return;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        collect_types(family, node, src, symbols);
        collect_implements(family, node, src, symbols);
        collect_fields(family, node, src, symbols);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    attach_named_tests(symbols);
}

fn owner_at(symbols: &[Symbol], line: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, symbol) in symbols.iter().enumerate() {
        if symbol.start <= line && line <= symbol.end {
            best = Some(match best {
                Some(j) if symbols[j].end - symbols[j].start <= symbol.end - symbol.start => j,
                _ => i,
            });
        }
    }
    best
}

fn type_owner(symbols: &[Symbol], line: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, symbol) in symbols.iter().enumerate() {
        if matches!(
            symbol.kind.as_str(),
            "type" | "interface" | "enum" | "alias"
        ) && symbol.start <= line
            && line <= symbol.end
        {
            best = Some(match best {
                Some(j) if symbols[j].end - symbols[j].start <= symbol.end - symbol.start => j,
                _ => i,
            });
        }
    }
    best.or_else(|| owner_at(symbols, line))
}

#[derive(Clone, Copy)]
pub(super) enum TypeRelation {
    Uses,
    Parameter,
    Return,
}

fn push_type(
    symbols: &mut [Symbol],
    index: usize,
    name: &str,
    line: usize,
    relation: TypeRelation,
) {
    if primitive(name) || !ident_ok(name) {
        return;
    }
    if symbols[index].name == name {
        return;
    }
    if let Some(site) = site(name, "", line, 0) {
        push_type_site(&mut symbols[index], site, relation);
    }
}

pub(super) fn push_type_site(symbol: &mut Symbol, site: Site, relation: TypeRelation) {
    if !matches!(relation, TypeRelation::Uses) && symbol.types.len() < 256 {
        symbol.types.insert(site.clone());
    }
    let sites = match relation {
        TypeRelation::Uses => &mut symbol.types,
        TypeRelation::Parameter => &mut symbol.param_types,
        TypeRelation::Return => &mut symbol.return_types,
    };
    if sites.len() < 256 {
        sites.insert(site);
    }
}

fn walk_type_names(node: Node, src: &str, out: &mut Vec<(String, usize)>) {
    if let Some(name) = type_name(node, src) {
        out.push((name, line(node)));
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk_type_names(child, src, out);
    }
}

pub(super) fn native_type_uses(node: Node, src: &str) -> Vec<(Site, TypeRelation)> {
    let relation = match node.kind() {
        "function_definition" => TypeRelation::Return,
        "parameter_declaration" | "optional_parameter_declaration" => {
            // An unindexed prototype or a function-pointer type does not
            // define a parameter of the enclosing symbol.
            let mut enclosing = node.parent();
            loop {
                let Some(parent) = enclosing else {
                    return Vec::new();
                };
                match parent.kind() {
                    "function_definition" => break,
                    "declaration"
                    | "field_declaration"
                    | "type_definition"
                    | "parameter_declaration"
                    | "optional_parameter_declaration"
                    | "alias_declaration" => return Vec::new(),
                    _ => enclosing = parent.parent(),
                }
            }
            TypeRelation::Parameter
        }
        "declaration" | "field_declaration" | "type_definition" | "alias_declaration" => {
            TypeRelation::Uses
        }
        _ => return Vec::new(),
    };
    let Some(ty) = node.child_by_field_name("type") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    walk_type_names(ty, src, &mut names);
    names
        .into_iter()
        .filter(|(name, _)| ident_ok(name) && !primitive(name))
        .filter_map(|(name, line)| site(&name, "", line, 0).map(|site| (site, relation)))
        .collect()
}

fn collect_types(family: Family, node: Node, src: &str, symbols: &mut [Symbol]) {
    if matches!(family, Family::CSharp | Family::Scala | Family::Dart) {
        let (key, relation) = match (family, node.kind()) {
            (Family::CSharp, "method_declaration") => ("returns", TypeRelation::Return),
            (Family::CSharp, "local_function_statement") => ("type", TypeRelation::Return),
            (Family::CSharp | Family::Scala, "parameter") | (Family::Scala, "class_parameter") => {
                ("type", TypeRelation::Parameter)
            }
            (Family::CSharp, "property_declaration" | "variable_declaration")
            | (Family::Scala, "val_definition" | "var_definition" | "type_definition") => {
                ("type", TypeRelation::Uses)
            }
            (Family::Scala, "function_definition" | "function_declaration") => {
                ("return_type", TypeRelation::Return)
            }
            (Family::Dart, "function_signature" | "getter_signature" | "setter_signature") => {
                ("return_type", TypeRelation::Return)
            }
            (Family::Dart, "formal_parameter") => ("type", TypeRelation::Parameter),
            _ => return,
        };
        let ty = node.child_by_field_name(key).or_else(|| {
            (family == Family::Dart && key == "type")
                .then(|| {
                    node.named_children(&mut node.walk())
                        .find(|item| item.kind() == "type")
                })
                .flatten()
        });
        if let Some(site) = ty.and_then(|ty| match family {
            Family::Scala => super::scala::type_site(ty, src),
            Family::Dart => super::dart::type_site(ty, src),
            _ => super::csharp::type_site(ty, src),
        }) && let Some(index) = owner_at(symbols, line(node))
        {
            push_type_site(&mut symbols[index], site, relation);
        }
        return;
    }
    let interesting = match family {
        Family::Rust => matches!(
            node.kind(),
            "parameter"
                | "function_item"
                | "function_signature_item"
                | "field_declaration"
                | "type_item"
        ),
        Family::TypeScript | Family::JavaScript => matches!(
            node.kind(),
            "required_parameter"
                | "optional_parameter"
                | "function_declaration"
                | "method_definition"
                | "method_signature"
                | "public_field_definition"
                | "property_signature"
                | "type_alias_declaration"
        ),
        Family::Python => matches!(
            node.kind(),
            "typed_parameter" | "function_definition" | "assignment"
        ),
        Family::Go => matches!(
            node.kind(),
            "parameter_declaration"
                | "function_declaration"
                | "method_declaration"
                | "field_declaration"
                | "type_spec"
        ),
        Family::Java => matches!(
            node.kind(),
            "formal_parameter"
                | "local_variable_declaration"
                | "method_declaration"
                | "constructor_declaration"
                | "field_declaration"
                | "record_declaration"
        ),
        Family::Kotlin => matches!(
            node.kind(),
            "parameter"
                | "function_declaration"
                | "class_parameter"
                | "property_declaration"
                | "type_alias"
        ),
        Family::C
        | Family::Cpp
        | Family::Sql
        | Family::Cobol
        | Family::GraphQl
        | Family::Proto
        | Family::CSharp
        | Family::Php
        | Family::Bash
        | Family::Zsh
        | Family::Ruby
        | Family::Lua
        | Family::Clojure
        | Family::ClojureScript
        | Family::R
        | Family::Swift
        | Family::Scala
        | Family::Dart
        | Family::Zig => false,
    };
    if !interesting {
        return;
    }
    let mut names = Vec::new();
    for key in [
        "type",
        "return_type",
        "result",
        "value",
        "right",
        "constraint",
    ] {
        if let Some(child) = node.child_by_field_name(key) {
            let relation = match key {
                "return_type" | "result" => TypeRelation::Return,
                _ => TypeRelation::Uses,
            };
            let mut found = Vec::new();
            walk_type_names(child, src, &mut found);
            names.extend(found.into_iter().map(|(name, line)| (name, line, relation)));
        }
    }
    if let Some(params) = node.child_by_field_name("parameters") {
        let mut found = Vec::new();
        walk_type_names(params, src, &mut found);
        names.extend(
            found
                .into_iter()
                .map(|(name, line)| (name, line, TypeRelation::Parameter)),
        );
    }
    if matches!(
        node.kind(),
        "parameter" | "formal_parameter" | "typed_parameter"
    ) && let Some(ty) = node.child_by_field_name("type")
    {
        let mut found = Vec::new();
        walk_type_names(ty, src, &mut found);
        names.extend(
            found
                .into_iter()
                .map(|(name, line)| (name, line, TypeRelation::Parameter)),
        );
    }
    let at = line(node);
    let Some(index) = owner_at(symbols, at) else {
        return;
    };
    for (name, line, relation) in names {
        push_type(symbols, index, &name, line, relation);
    }
}

#[derive(Clone, Copy)]
enum InheritanceRelation {
    Implements,
    Extends,
    Inherits,
}

fn collect_implements(family: Family, node: Node, src: &str, symbols: &mut [Symbol]) {
    let mut names: Vec<(String, InheritanceRelation)> = Vec::new();
    match family {
        Family::Rust if node.kind() == "impl_item" => {
            if let Some(trait_name) = node
                .child_by_field_name("trait")
                .and_then(|n| type_name(n, src))
            {
                names.push((trait_name, InheritanceRelation::Implements));
            }
        }
        Family::TypeScript | Family::JavaScript
            if matches!(
                node.kind(),
                "class_declaration" | "abstract_class_declaration" | "interface_declaration"
            ) =>
        {
            heritage(node, src, &mut names);
        }
        Family::Python if node.kind() == "class_definition" => {
            if let Some(bases) = node.child_by_field_name("superclasses") {
                let mut collected = Vec::new();
                walk_type_names(bases, src, &mut collected);
                names.extend(
                    collected
                        .into_iter()
                        .map(|(name, _)| (name, InheritanceRelation::Inherits)),
                );
            }
        }
        Family::Java
            if matches!(
                node.kind(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            ) =>
        {
            if let Some(super_class) = node.child_by_field_name("superclass") {
                if let Some(name) = type_name(super_class, src) {
                    names.push((name, InheritanceRelation::Extends));
                } else {
                    let mut collected = Vec::new();
                    walk_type_names(super_class, src, &mut collected);
                    names.extend(
                        collected
                            .into_iter()
                            .map(|(name, _)| (name, InheritanceRelation::Extends)),
                    );
                }
            }
            if let Some(interfaces) = node
                .child_by_field_name("interfaces")
                .or_else(|| node.child_by_field_name("super_interfaces"))
            {
                let mut collected = Vec::new();
                walk_type_names(interfaces, src, &mut collected);
                names.extend(
                    collected
                        .into_iter()
                        .map(|(name, _)| (name, InheritanceRelation::Implements)),
                );
            }
        }
        Family::Kotlin if node.kind() == "class_declaration" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if matches!(
                    child.kind(),
                    "delegation_specifier" | "delegation_specifiers" | "constructor_invocation"
                ) {
                    let mut collected = Vec::new();
                    walk_type_names(child, src, &mut collected);
                    names.extend(
                        collected
                            .into_iter()
                            .map(|(name, _)| (name, InheritanceRelation::Inherits)),
                    );
                }
            }
        }
        Family::Go if node.kind() == "field_declaration" => {
            // Embedded field: type with no field name.
            if node.child_by_field_name("name").is_none()
                && let Some(ty) = node.child_by_field_name("type")
                && let Some(name) = type_name(ty, src)
            {
                names.push((name, InheritanceRelation::Inherits));
            }
        }
        Family::Cpp if matches!(node.kind(), "class_specifier" | "struct_specifier") => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "base_class_clause" {
                    let mut collected = Vec::new();
                    walk_type_names(child, src, &mut collected);
                    for (name, _) in collected {
                        names.push((name.clone(), InheritanceRelation::Inherits));
                        // Preserve the existing C++ graph contract while the
                        // more precise inheritance relation is introduced.
                        names.push((name, InheritanceRelation::Implements));
                    }
                }
            }
        }
        _ => {}
    }
    if names.is_empty() {
        return;
    }
    let at = line(node);
    let index = if family == Family::Rust {
        node.child_by_field_name("type")
            .and_then(|n| type_name(n, src))
            .and_then(|ty| {
                symbols.iter().position(|s| {
                    s.name == ty && matches!(s.kind.as_str(), "type" | "enum" | "alias")
                })
            })
            .or_else(|| type_owner(symbols, at))
    } else {
        type_owner(symbols, at)
    };
    let Some(index) = index else {
        return;
    };
    for (name, relation) in names {
        if primitive(&name) || name == symbols[index].name {
            continue;
        }
        if let Some(site) = site(&name, "", at, 0) {
            let sites = match relation {
                InheritanceRelation::Implements => &mut symbols[index].implements,
                InheritanceRelation::Extends => &mut symbols[index].extends,
                InheritanceRelation::Inherits => &mut symbols[index].inherits,
            };
            if sites.len() < 64 {
                sites.insert(site);
            }
        }
    }
}

fn heritage(node: Node, src: &str, names: &mut Vec<(String, InheritanceRelation)>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let relation = match child.kind() {
            "extends_clause" | "extends_type_clause" => InheritanceRelation::Extends,
            "implements_clause" => InheritanceRelation::Implements,
            "class_heritage" => {
                heritage(child, src, names);
                continue;
            }
            _ => continue,
        };
        let mut collected = Vec::new();
        walk_type_names(child, src, &mut collected);
        names.extend(collected.into_iter().map(|(name, _)| (name, relation)));
    }
}

fn collect_fields(family: Family, node: Node, src: &str, symbols: &mut [Symbol]) {
    let access = match (family, node.kind()) {
        (Family::Rust, "field_expression") => Some(("field", "value")),
        (Family::JavaScript | Family::TypeScript, "member_expression") => {
            Some(("property", "object"))
        }
        (Family::Python, "attribute") => Some(("attribute", "object")),
        (Family::Go, "selector_expression") => Some(("field", "operand")),
        (Family::Java, "field_access") => Some(("field", "object")),
        (Family::Kotlin, "navigation_expression") => None,
        (Family::C | Family::Cpp, "field_expression") => Some(("field", "argument")),
        _ => None,
    };
    let (name, receiver) = if family == Family::Kotlin && node.kind() == "navigation_expression" {
        let Some(last) = node.named_child(node.named_child_count().saturating_sub(1)) else {
            return;
        };
        let recv = node.named_child(0).map(|n| text(n, src)).unwrap_or("");
        (text(last, src), recv)
    } else if let Some((field_key, object_key)) = access {
        let Some(name_node) = node.child_by_field_name(field_key) else {
            return;
        };
        let recv = node
            .child_by_field_name(object_key)
            .map(|n| text(n, src))
            .unwrap_or("");
        (text(name_node, src), recv)
    } else {
        return;
    };
    if is_call_target(node) {
        return;
    }
    let write = is_assignment_lhs(node);
    if !ident_ok(name) {
        return;
    }
    let recv = if ident_ok(receiver) || matches!(receiver, "self" | "this" | "Self") {
        receiver
    } else {
        "*"
    };
    let at = line(node);
    let Some(index) = owner_at(symbols, at) else {
        return;
    };
    if let Some(site) = site(name, recv, at, 0) {
        if symbols[index].accesses.len() < 256 {
            symbols[index].accesses.insert(site.clone());
        }
        if write {
            if symbols[index].writes.len() < 256 {
                symbols[index].writes.insert(site);
            }
        } else if symbols[index].fields.len() < 256 {
            symbols[index].fields.insert(site);
        }
    }
}

fn is_assignment_lhs(node: Node) -> bool {
    let mut current = node;
    for _ in 0..4 {
        let Some(parent) = current.parent() else {
            return false;
        };
        if matches!(
            parent.kind(),
            "assignment_expression"
                | "assignment_statement"
                | "assignment"
                | "augmented_assignment"
                | "augmented_assignment_expression"
                | "compound_assignment_expr"
                | "short_var_declaration"
        ) {
            return parent
                .child_by_field_name("left")
                .is_some_and(|left| contains_node(left, node));
        }
        if matches!(
            parent.kind(),
            "parenthesized_expression" | "expression_list" | "tuple_expression"
        ) {
            current = parent;
            continue;
        }
        return false;
    }
    false
}

fn contains_node(root: Node, target: Node) -> bool {
    if root.id() == target.id() {
        return true;
    }
    let mut cursor = root.walk();
    root.named_children(&mut cursor)
        .any(|child| contains_node(child, target))
}

fn is_call_target(node: Node) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    matches!(
        parent.kind(),
        "call_expression" | "call" | "method_invocation" | "macro_invocation" | "new_expression"
    ) && parent
        .child_by_field_name("function")
        .or_else(|| parent.child_by_field_name("name"))
        .or_else(|| parent.child_by_field_name("constructor"))
        .is_some_and(|n| n.id() == node.id())
}

fn attach_named_tests(symbols: &mut [Symbol]) {
    let names: Vec<(String, String)> = symbols
        .iter()
        .filter(|s| !s.is_test)
        .map(|s| (s.name.clone(), s.qualified.clone()))
        .collect();
    for symbol in symbols.iter_mut().filter(|s| s.is_test) {
        let stem = test_stem(&symbol.name);
        if stem.is_empty() {
            continue;
        }
        for (name, _) in &names {
            if (name.eq_ignore_ascii_case(&stem) || stem.eq_ignore_ascii_case(name))
                && let Some(site) = site(name, "", symbol.start, 0)
                && symbol.tests.len() < 64
            {
                symbol.tests.insert(site);
            }
        }
    }
}

fn test_stem(name: &str) -> String {
    let trimmed = name
        .strip_prefix("test_")
        .or_else(|| name.strip_prefix("Test"))
        .or_else(|| name.strip_suffix("_test"))
        .or_else(|| name.strip_suffix("Test"))
        .unwrap_or(name);
    trimmed.trim_matches('_').to_owned()
}

fn test_token(name: &str) -> bool {
    if name.starts_with("test_") || name.ends_with("_test") {
        return true;
    }
    if let Some(rest) = name.strip_prefix("Test") {
        return rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_uppercase() || c == '_');
    }
    if let Some(stem) = name.strip_suffix("Test") {
        return stem.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    }
    false
}

pub fn is_test_name(family: Family, name: &str, node: Node, src: &str) -> bool {
    let mut is_test = test_token(name);
    match family {
        Family::Rust => {
            let mut attr = node.prev_named_sibling();
            while let Some(a) = attr.filter(|a| a.kind() == "attribute_item") {
                let label = text(a, src).split(['(', ']']).next().unwrap_or("");
                is_test |= label == "#[test" || label.ends_with("::test");
                attr = a.prev_named_sibling();
            }
        }
        Family::Java | Family::Kotlin => {
            let mut prev = node.prev_named_sibling();
            while let Some(a) = prev {
                if matches!(
                    a.kind(),
                    "annotation" | "marker_annotation" | "modifiers" | "modifier"
                ) {
                    let label = text(a, src);
                    is_test |= label.contains("@Test") || label.contains("@ParameterizedTest");
                    prev = a.prev_named_sibling();
                } else {
                    break;
                }
            }
            if let Some(parent) = node.parent() {
                let mut cursor = parent.walk();
                for child in parent.named_children(&mut cursor) {
                    if child.end_byte() <= node.start_byte()
                        && matches!(
                            child.kind(),
                            "annotation" | "marker_annotation" | "modifiers"
                        )
                    {
                        let label = text(child, src);
                        is_test |= label.contains("@Test");
                    }
                }
            }
        }
        Family::Python => {
            is_test |= name.starts_with("test");
        }
        _ => {}
    }
    is_test
}
