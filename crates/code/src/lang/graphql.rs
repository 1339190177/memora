//! GraphQL types, operations, fragments, implements edges and type uses.
use super::walk::{self, Def, Spec};
use super::{Family, ident_ok, line, primitive, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let (mut symbols, imports) = walk::extract(
        &Spec {
            family: Family::GraphQl,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
    );
    if mode.semantic() {
        attach(root, src, &mut symbols);
    }
    (symbols, imports)
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "object_type_definition"
        | "union_type_definition"
        | "input_object_type_definition"
        | "scalar_type_definition"
        | "directive_definition" => "type",
        "interface_type_definition" => "interface",
        "enum_type_definition" => "enum",
        "fragment_definition" | "operation_definition" => "function",
        _ => return None,
    };
    let (name_node, name) = graphql_name(node, src)?;
    Some(Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn owner(node: Node, src: &str, _current: &str) -> Option<String> {
    if matches!(
        node.kind(),
        "object_type_definition" | "interface_type_definition" | "input_object_type_definition"
    ) {
        graphql_name(node, src).map(|(_, name)| name)
    } else {
        None
    }
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() != "fragment_spread" {
        return None;
    }
    let (name_node, name) = graphql_name(node, src)?;
    site(&name, "", line(name_node), super::col(name_node))
}

fn imports(_root: Node, _src: &str) -> Vec<Import> {
    Vec::new()
}

fn attach(root: Node, src: &str, symbols: &mut [Symbol]) {
    if symbols.is_empty() {
        return;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "object_type_definition" | "interface_type_definition" => {
                if let Some((_, owner)) = graphql_name(node, src)
                    && let Some(index) = symbols.iter().position(|s| s.name == owner)
                {
                    collect_implements(node, src, &mut symbols[index]);
                    collect_field_types(node, src, &mut symbols[index]);
                }
            }
            "union_type_definition" => {
                if let Some((_, owner)) = graphql_name(node, src)
                    && let Some(index) = symbols.iter().position(|s| s.name == owner)
                {
                    collect_named_types(node, src, &mut symbols[index], false);
                }
            }
            "input_object_type_definition" | "directive_definition" => {
                if let Some((_, owner)) = graphql_name(node, src)
                    && let Some(index) = symbols.iter().position(|s| s.name == owner)
                {
                    collect_field_types(node, src, &mut symbols[index]);
                }
            }
            "fragment_definition" | "operation_definition" => {
                if let Some((_, owner)) = graphql_name(node, src)
                    && let Some(index) = symbols.iter().position(|s| s.name == owner)
                {
                    collect_named_types(node, src, &mut symbols[index], true);
                    if node.kind() == "operation_definition"
                        && let Some(site) = site(&owner, "graphql", symbols[index].start, 0)
                        && symbols[index].handles_graphql.len() < 64
                    {
                        symbols[index].handles_graphql.insert(site);
                    }
                }
            }
            "fragment_spread" => {
                if let Some(call) = call(node, src)
                    && let Some(index) = owner_at(symbols, call.line)
                    && symbols[index].calls.len() < 1024
                {
                    symbols[index].calls.insert(call);
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn collect_implements(node: Node, src: &str, symbol: &mut Symbol) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "implements_interfaces" {
            collect_named_types_into(child, src, symbol, true);
        }
    }
}

fn collect_field_types(node: Node, src: &str, symbol: &mut Symbol) {
    collect_named_types(node, src, symbol, false);
}

fn collect_named_types(node: Node, src: &str, symbol: &mut Symbol, _skip_self: bool) {
    collect_named_types_into(node, src, symbol, false);
}

fn collect_named_types_into(node: Node, src: &str, symbol: &mut Symbol, implements: bool) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "named_type"
            && let Some((_, name)) = graphql_name(current, src)
            && !builtin(&name)
            && name != symbol.name
            && let Some(site) = site(&name, "", line(current), 0)
        {
            if implements {
                if symbol.implements.len() < 64 {
                    symbol.implements.insert(site);
                }
            } else if symbol.types.len() < 256 {
                symbol.types.insert(site);
            }
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn graphql_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    if node.kind() == "name" {
        return clean(node, src);
    }
    if let Some(name) = named_child_kind(node, "name") {
        return clean(name, src);
    }
    if let Some(fragment) = named_child_kind(node, "fragment_name") {
        return graphql_name(fragment, src);
    }
    if let Some(named) = named_child_kind(node, "named_type") {
        return graphql_name(named, src);
    }
    None
}

fn named_child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn clean<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let name = text(node, src).trim();
    ident_ok(name).then(|| (node, name.to_owned()))
}

fn builtin(name: &str) -> bool {
    primitive(name) || matches!(name, "Int" | "Float" | "Boolean" | "ID" | "String")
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
