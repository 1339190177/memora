//! Java classes, interfaces, methods, imports and invocations.
use super::jvm;
use super::walk::{self, Def, Spec};
use super::{Family, field, ident_ok, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_facts(
        &Spec {
            family: Family::Java,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, mode),
            imports,
        },
        root,
        src,
        mode,
        jvm::java_declaration,
        |node, src, symbol| jvm::observe_field(Family::Java, node, src, symbol),
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_declaration" | "record_declaration" => "type",
        "interface_declaration" | "annotation_type_declaration" => "interface",
        "enum_declaration" => "enum",
        "method_declaration" | "constructor_declaration" => "function",
        _ => return jvm::property_definition(Family::Java, node, src),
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
    match node.kind() {
        "method_invocation" => {
            let name = field(node, "name", src)?;
            let recv = node
                .child_by_field_name("object")
                .map(|n| text(n, src))
                .unwrap_or("");
            let receiver = if ident_ok(recv) || matches!(recv, "this" | "super") {
                recv
            } else if recv.is_empty() {
                ""
            } else {
                "*"
            };
            let call = super::site(name, receiver, super::line(node), super::col(node))?;
            Some(jvm::typed_call(
                Family::Java,
                node.child_by_field_name("object"),
                src,
                mode,
                call,
            ))
        }
        "object_creation_expression" => {
            let ty = node.child_by_field_name("type")?;
            let name = jvm::declared_type(ty, src)?;
            super::site(&name, "", super::line(node), super::col(node))
        }
        _ => None,
    }
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.kind() != "import_declaration" {
            continue;
        }
        let raw = text(node, src)
            .trim()
            .trim_start_matches("import")
            .trim()
            .trim_start_matches("static")
            .trim()
            .trim_end_matches(';')
            .trim();
        if raw.ends_with(".*") {
            let module = raw.trim_end_matches(".*");
            walk::bind_import(&mut out, node, module, "*", "*");
            continue;
        }
        if let Some((module, name)) = raw.rsplit_once('.') {
            walk::bind_import(&mut out, node, module, name, name);
        }
    }
    out
}
