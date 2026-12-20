//! Objective-C containers and their members share the ordinary graph walker.
use super::walk::{self, Def, Spec};
use super::{Family, declarator_name, ident_ok, text};
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::HashSet;
use tree_sitter::Node;

type MethodKey = (String, bool, String);

#[derive(Default)]
struct Declarations {
    interfaces: HashSet<String>,
    methods: HashSet<MethodKey>,
}

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let declarations = Declarations::collect(root, src);
    walk::extract(
        &Spec {
            family: Family::Objc,
            definition: |node, src| declarations.definition(node, src),
            owner: |node: Node<'_>, src: &str, _: &str| {
                container_name(node, src).map(|(_, name)| name)
            },
            call: |_: Node<'_>, _: &str| None,
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    )
}

impl Declarations {
    fn collect(root: Node, src: &str) -> Self {
        let mut result = Self::default();
        let mut nodes = vec![root];
        while let Some(node) = nodes.pop() {
            match node.kind() {
                "class_interface" => {
                    if let Some((_, name)) = container_name(node, src) {
                        result.interfaces.insert(name);
                    }
                }
                "method_definition" => {
                    if let Some(key) = method_key(node, src) {
                        result.methods.insert(key);
                    }
                    continue;
                }
                "function_definition" => continue,
                _ => {}
            }
            let mut cursor = node.walk();
            nodes.extend(node.named_children(&mut cursor));
        }
        result
    }

    fn definition<'a>(&self, node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
        let (kind, name_node, name, owner) = match node.kind() {
            "class_interface" | "class_implementation" | "protocol_declaration" => {
                let (name_node, name) = container_name(node, src)?;
                if node.kind() == "class_implementation" && self.interfaces.contains(&name) {
                    return None;
                }
                let kind = if node.kind() == "protocol_declaration" {
                    "interface"
                } else {
                    "type"
                };
                (kind, name_node, name, None)
            }
            "method_definition" | "method_declaration" => {
                if node.kind() == "method_declaration"
                    && method_key(node, src).is_some_and(|key| self.methods.contains(&key))
                {
                    return None;
                }
                let name_node = method_label(node)?;
                ("function", name_node, text(name_node, src).to_owned(), None)
            }
            "function_definition" => {
                let (name_node, name) = declarator_name(node, src)?;
                ("function", name_node, name.to_owned(), Some(String::new()))
            }
            "struct_declarator"
                if node.parent().is_some_and(|parent| {
                    parent.kind() == "struct_declaration"
                        && parent
                            .parent()
                            .is_some_and(|parent| parent.kind() == "property_declaration")
                }) =>
            {
                let (name_node, name) = declarator_name(node, src)?;
                ("field", name_node, name.to_owned(), None)
            }
            _ => return None,
        };
        Some(Def {
            kind,
            name_node,
            name,
            owner,
        })
    }
}

fn container_name<'a>(node: Node<'a>, src: &str) -> Option<(Node<'a>, String)> {
    if !matches!(
        node.kind(),
        "class_interface" | "class_implementation" | "protocol_declaration"
    ) {
        return None;
    }
    let mut cursor = node.walk();
    let name_node = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "identifier")?;
    let name = text(name_node, src);
    if !ident_ok(name) {
        return None;
    }
    let name = match node.child_by_field_name("category") {
        Some(category) => {
            let category = text(category, src);
            if !ident_ok(category) {
                return None;
            }
            format!("{name}({category})")
        }
        None => name.to_owned(),
    };
    Some((name_node, name))
}

fn method_label(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == "identifier")
}

fn method_key(node: Node, src: &str) -> Option<MethodKey> {
    let class_method = node.child(0)?.kind() == "+";
    let container = node.parent()?;
    let container = if container.kind() == "implementation_definition" {
        container.parent()?
    } else {
        container
    };
    let (_, owner) = container_name(container, src)?;
    if container.kind() == "protocol_declaration" {
        return None;
    }
    let mut selector = String::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "identifier" => selector.push_str(text(child, src)),
            "method_parameter" => selector.push(':'),
            "compound_statement" | "declaration" => break,
            _ => {}
        }
        if selector.len() > 180 {
            return None;
        }
    }
    (!selector.is_empty()).then_some((owner, class_method, selector))
}

pub(super) fn valid_name(name: &str) -> bool {
    if let Some((class, category)) = name.strip_suffix(')').and_then(|name| name.split_once('(')) {
        return ident_ok(class) && ident_ok(category) && name.len() <= 180;
    }
    ident_ok(name)
}
