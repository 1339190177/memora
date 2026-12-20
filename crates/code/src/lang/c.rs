//! C functions, structs, enums, typedefs, includes and calls.
use super::walk::{self, Def, Spec};
use super::{Family, declarator_name, field, ident_ok, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract_with_types(
        &Spec {
            family: Family::C,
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
        "struct_specifier" | "union_specifier" if node.child_by_field_name("body").is_some() => {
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
        "type_definition" => {
            let declarator = node.child_by_field_name("declarator")?;
            let (name_node, name) = declarator_name(declarator, src)?;
            ident_ok(name).then(|| Def {
                kind: "alias",
                name_node,
                name: name.to_owned(),
                owner: None,
            })
        }
        _ => None,
    }
}

fn owner(node: Node, src: &str, _current: &str) -> Option<String> {
    if matches!(
        node.kind(),
        "struct_specifier" | "union_specifier" | "enum_specifier"
    ) {
        walk::name_field(node, src).map(|(_, name)| name)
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
        current = current.child_by_field_name("declarator")?;
    }
    None
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() != "call_expression" {
        return None;
    }
    walk::call_named(node, src, "function")
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    includes(root, src)
}

pub fn includes(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "preproc_include" {
            let path = field(node, "path", src).unwrap_or("").trim();
            let system = path.starts_with('<');
            let module = path.trim_matches(|c| matches!(c, '"' | '<' | '>'));
            if !module.is_empty() {
                let local = module
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(module)
                    .trim_end_matches(".h")
                    .trim_end_matches(".hpp");
                walk::bind_import(
                    &mut out,
                    node,
                    module,
                    if system { "system" } else { "quoted" },
                    local,
                );
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}
