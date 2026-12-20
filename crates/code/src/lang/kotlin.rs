//! Kotlin classes, objects, functions, imports and calls.
use super::jvm;
use super::walk::{self, Def, Spec};
use super::{Family, ident_ok, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_facts(
        &Spec {
            family: Family::Kotlin,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, mode),
            imports,
        },
        root,
        src,
        mode,
        |node, _| node,
        |node, src, symbol| jvm::observe_field(Family::Kotlin, node, src, symbol),
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_declaration" => "type",
        "object_declaration" | "companion_object" => "object",
        "function_declaration" | "secondary_constructor" => "function",
        "type_alias" => "alias",
        _ => return jvm::property_definition(Family::Kotlin, node, src),
    };
    if node.kind() == "companion_object" {
        let name_node = node.child_by_field_name("name").unwrap_or(node);
        return Some(Def {
            kind,
            name_node,
            name: "Companion".into(),
            owner: None,
        });
    }
    let (name_node, name) = walk::name_field(node, src)?;
    let kind = if node.kind() == "class_declaration" {
        class_kind(node, src)
    } else {
        kind
    };
    Some(Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn class_kind(node: Node, src: &str) -> &'static str {
    let header = text(node, src);
    if header.contains("interface ") {
        "interface"
    } else if header.contains("enum class ") {
        "enum"
    } else {
        "type"
    }
}

fn call(node: Node, src: &str, mode: ExtractMode) -> Option<Site> {
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node.named_child(0)?;
    match function.kind() {
        "simple_identifier" | "identifier" => super::site(
            text(function, src),
            "",
            super::line(function),
            super::col(function),
        ),
        "navigation_expression" => {
            let name_node = function.named_child(function.named_child_count().saturating_sub(1))?;
            let recv = function.named_child(0).map(|n| text(n, src)).unwrap_or("");
            let receiver = if ident_ok(recv) { recv } else { "*" };
            let call = super::site(
                text(name_node, src),
                receiver,
                super::line(name_node),
                super::col(name_node),
            )?;
            Some(jvm::typed_call(
                Family::Kotlin,
                function.named_child(0),
                src,
                mode,
                call,
            ))
        }
        _ => walk::call_named(node, src, "function"),
    }
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "import_header" | "import") {
            let raw = text(node, src)
                .trim()
                .trim_start_matches("import")
                .trim()
                .trim_end_matches(';')
                .trim();
            let (path, alias) = raw
                .split_once(" as ")
                .map(|(p, a)| (p.trim(), a.trim()))
                .unwrap_or((raw, ""));
            if path.ends_with(".*") {
                walk::bind_import(&mut out, node, path.trim_end_matches(".*"), "*", "*");
            } else if let Some((module, name)) = path.rsplit_once('.') {
                let local = if alias.is_empty() { name } else { alias };
                walk::bind_import(&mut out, node, module, name, local);
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}
