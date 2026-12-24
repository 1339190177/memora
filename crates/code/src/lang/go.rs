//! Go symbols, package imports, methods with receivers, and calls.
use super::walk::{self, Def, Spec};
use super::{Family, field, ident_ok, text, type_name};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

mod fields;
pub(crate) const IMPLICIT_IMPORT: &str = "go_package";

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_facts(
        &Spec {
            family: Family::Go,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
        fields::declaration_node,
        fields::observe,
    )
}

pub(crate) fn package_name(root: Node, src: &str) -> Option<String> {
    let mut children = root.walk();
    let clause = root
        .named_children(&mut children)
        .find(|node| node.kind() == "package_clause")?;
    let name = text(clause.named_child(0)?, src);
    ident_ok(name).then(|| name.to_owned())
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    match node.kind() {
        "function_declaration" | "method_declaration" | "method_elem" | "method_spec" => {
            let (name_node, name) = walk::name_field(node, src)?;
            let owner = if node.kind() == "method_declaration" {
                receiver_type(node, src)
            } else {
                None
            };
            Some(Def {
                kind: "function",
                name_node,
                name,
                owner,
            })
        }
        "field_identifier" | "type_identifier" => fields::definition(node, src),
        "const_spec" | "type_alias" => {
            let (name_node, name) = walk::name_field(node, src)?;
            let kind = if node.kind() == "const_spec" {
                "constant"
            } else {
                "alias"
            };
            Some(Def {
                kind,
                name_node,
                name,
                owner: None,
            })
        }
        "type_spec" => {
            let (name_node, name) = walk::name_field(node, src)?;
            let kind = match node.child_by_field_name("type").map(|n| n.kind()) {
                Some("interface_type") => "interface",
                Some("struct_type") => "type",
                _ => "alias",
            };
            Some(Def {
                kind,
                name_node,
                name,
                owner: None,
            })
        }
        _ => None,
    }
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    if node.kind() == "method_declaration" {
        receiver_type(node, src)
    } else {
        let _ = current;
        None
    }
}

fn receiver_type(node: Node, src: &str) -> Option<String> {
    let recv = node.child_by_field_name("receiver")?;
    let mut cursor = recv.walk();
    for child in recv.named_children(&mut cursor) {
        if let Some(ty) = child.child_by_field_name("type").or(Some(child))
            && let Some(name) = type_name(ty, src)
        {
            return Some(name);
        }
    }
    None
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() != "call_expression" {
        return None;
    }
    let site = walk::call_named(node, src, "function")?;
    let binding = if site.receiver.is_empty() {
        &site.name
    } else {
        site.receiver.split('.').next()?
    };
    (!fields::shadows_call(node, binding, src)).then_some(site)
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "import_spec" {
            let path = field(node, "path", src)
                .unwrap_or("")
                .trim_matches(['"', '`']);
            if path.is_empty() {
                continue;
            }
            let alias = field(node, "name", src);
            let local = alias.unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
            if local != "_" && local != "." && ident_ok(local) {
                walk::bind_import(
                    &mut out,
                    node,
                    path,
                    if alias.is_some() {
                        "*"
                    } else {
                        IMPLICIT_IMPORT
                    },
                    local,
                );
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    let _ = text(root, src);
    out
}
