//! C++ classes, methods, namespaces, inheritance and calls. Shares include
//! extraction with C.
use super::c;
use super::walk::{self, Def, Spec};
use super::{Family, declarator_name, ident_ok, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_types(
        &Spec {
            family: Family::Cpp,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
        super::semantic::native_type_uses,
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    match node.kind() {
        "function_definition" => {
            let declarator = node.child_by_field_name("declarator")?;
            let (name_node, name) = declarator_name(declarator, src)?;
            ident_ok(name).then(|| Def {
                kind: "function",
                name_node,
                name: name.to_owned(),
                owner: qualifier(declarator, src),
            })
        }
        "class_specifier" | "struct_specifier" if node.child_by_field_name("body").is_some() => {
            let (name_node, name) = walk::name_field(node, src)?;
            Some(Def {
                kind: "type",
                name_node,
                name,
                owner: None,
            })
        }
        "enum_specifier" => {
            let (name_node, name) = walk::name_field(node, src)?;
            Some(Def {
                kind: "enum",
                name_node,
                name,
                owner: None,
            })
        }
        "alias_declaration" | "type_definition" => {
            if let Some((name_node, name)) = walk::name_field(node, src) {
                return Some(Def {
                    kind: "alias",
                    name_node,
                    name,
                    owner: None,
                });
            }
            let declarator = node.child_by_field_name("declarator")?;
            let (name_node, name) = declarator_name(declarator, src)?;
            ident_ok(name).then(|| Def {
                kind: "alias",
                name_node,
                name: name.to_owned(),
                owner: None,
            })
        }
        "namespace_definition" => {
            let (name_node, name) = walk::name_field(node, src)?;
            Some(Def {
                kind: "type",
                name_node,
                name,
                owner: None,
            })
        }
        _ => None,
    }
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    if matches!(
        node.kind(),
        "class_specifier" | "struct_specifier" | "namespace_definition"
    ) {
        let name = walk::name_field(node, src).map(|(_, name)| name)?;
        if current.is_empty() {
            Some(name)
        } else {
            Some(format!("{current}::{name}"))
        }
    } else {
        None
    }
}

fn qualifier(declarator: Node, src: &str) -> Option<String> {
    let mut current = declarator;
    for _ in 0..6 {
        if current.kind() == "qualified_identifier" {
            let raw = text(current, src);
            return raw.rsplit_once("::").map(|(o, _)| o.to_owned());
        }
        current = current
            .child_by_field_name("declarator")
            .or_else(|| current.named_child(0))?;
    }
    None
}

fn call(node: Node, src: &str) -> Option<Site> {
    match node.kind() {
        "call_expression" => walk::call_named(node, src, "function"),
        "new_expression" => {
            let ty = node.child_by_field_name("type")?;
            let name = super::type_name(ty, src)?;
            super::site(&name, "", super::line(node), super::col(node))
        }
        _ => None,
    }
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    c::includes(root, src)
}
