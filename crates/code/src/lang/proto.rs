//! Protobuf messages, enums, services, RPC methods, oneofs, imports and type uses.
use super::walk::{self, Def, Spec};
use super::{Family, ident_ok, line, primitive, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let (mut symbols, imports) = walk::extract(
        &Spec {
            family: Family::Proto,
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
        "message" | "service" | "oneof" => "type",
        "enum" => "enum",
        "rpc" => "function",
        _ => return None,
    };
    let (name_node, name) = proto_name(node, src)?;
    Some(Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    match node.kind() {
        "package" => package_name(node, src),
        "message" | "service" | "enum" => proto_name(node, src).map(|(_, name)| {
            if current.is_empty() {
                name
            } else if current.ends_with(&name) {
                current.to_owned()
            } else {
                format!("{current}::{name}")
            }
        }),
        _ => None,
    }
}

fn call(_node: Node, _src: &str) -> Option<Site> {
    None
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        if node.kind() != "import" {
            continue;
        }
        let Some(path_node) = node.child_by_field_name("path") else {
            continue;
        };
        let module = string_content(path_node, src);
        if module.is_empty() {
            continue;
        }
        let local = module
            .rsplit('/')
            .next()
            .unwrap_or(&module)
            .trim_end_matches(".proto");
        walk::bind_import(&mut out, node, &module, "*", local);
    }
    out
}

fn attach(root: Node, src: &str, symbols: &mut [Symbol]) {
    if symbols.is_empty() {
        return;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "field" | "map_field" | "oneof_field" | "rpc")
            && let Some(index) = owner_for(node, src, symbols)
        {
            if node.kind() == "rpc" {
                collect_rpc_types(node, src, &mut symbols[index]);
                if let Some((_, name)) = proto_name(node, src)
                    && let Some(site) = site(&name, "grpc", line(node), 0)
                    && symbols[index].handles_grpc.len() < 64
                {
                    symbols[index].handles_grpc.insert(site);
                }
            } else {
                collect_types(node, src, &mut symbols[index]);
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn collect_types(node: Node, src: &str, symbol: &mut Symbol) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        push_type_ref(current, src, symbol, false, false);
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn collect_rpc_types(node: Node, src: &str, symbol: &mut Symbol) {
    let mut types = Vec::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "message_or_enum_type" {
            types.push(child);
        }
    }
    if let Some(request) = types.first() {
        push_type_ref(*request, src, symbol, true, false);
    }
    if let Some(response) = types.get(1).or(types.first()) {
        push_type_ref(*response, src, symbol, false, true);
    }
}

fn push_type_ref(node: Node, src: &str, symbol: &mut Symbol, parameter: bool, returns: bool) {
    if !matches!(node.kind(), "message_or_enum_type" | "type") {
        return;
    }
    let Some(name) = type_leaf(node, src) else {
        return;
    };
    if scalar(&name) || name == symbol.name {
        return;
    }
    let Some(site) = site(&name, "", line(node), 0) else {
        return;
    };
    if parameter && symbol.param_types.len() < 256 {
        symbol.param_types.insert(site.clone());
    }
    if returns && symbol.return_types.len() < 256 {
        symbol.return_types.insert(site.clone());
    }
    if symbol.types.len() < 256 {
        symbol.types.insert(site);
    }
}

fn proto_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let name_node = match node.kind() {
        "message" => named_child_kind(node, "message_name")?,
        "enum" => named_child_kind(node, "enum_name")?,
        "service" => named_child_kind(node, "service_name")?,
        "rpc" => named_child_kind(node, "rpc_name")?,
        "oneof" => named_child_kind(node, "identifier")?,
        "message_name" | "enum_name" | "service_name" | "rpc_name" | "identifier" => node,
        _ => named_child_kind(node, "identifier").unwrap_or(node),
    };
    let ident = named_child_kind(name_node, "identifier").unwrap_or(name_node);
    clean(ident, src)
}

fn package_name(node: Node, src: &str) -> Option<String> {
    let raw = text(node, src)
        .trim()
        .trim_start_matches("package")
        .trim()
        .trim_end_matches(';')
        .trim();
    if raw.is_empty() {
        return None;
    }
    Some(raw.replace('.', "::"))
}

fn type_leaf(node: Node, src: &str) -> Option<String> {
    let raw = text(node, src).trim();
    let name = raw.rsplit('.').next().unwrap_or(raw);
    ident_ok(name).then(|| name.to_owned())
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

fn string_content(node: Node, src: &str) -> String {
    if let Some(content) = named_child_kind(node, "string_content") {
        return text(content, src).to_owned();
    }
    text(node, src).trim().trim_matches(['"', '\'']).to_owned()
}

fn scalar(name: &str) -> bool {
    primitive(name)
        || matches!(
            name,
            "double"
                | "float"
                | "int32"
                | "int64"
                | "uint32"
                | "uint64"
                | "sint32"
                | "sint64"
                | "fixed32"
                | "fixed64"
                | "sfixed32"
                | "sfixed64"
                | "bool"
                | "string"
                | "bytes"
        )
}

fn owner_for(node: Node, src: &str, symbols: &[Symbol]) -> Option<usize> {
    let at = line(node);
    if node.kind() == "rpc"
        && let Some((_, name)) = proto_name(node, src)
    {
        let service = enclosing_name(node, src, "service");
        if let Some(index) = symbols.iter().position(|symbol| {
            symbol.kind == "function"
                && symbol.name == name
                && symbol.start <= at
                && at <= symbol.end
                && service.as_ref().is_none_or(|owner| {
                    symbol.qualified == format!("{owner}::{name}")
                        || symbol.qualified.ends_with(&format!("::{owner}::{name}"))
                })
        }) {
            return Some(index);
        }
    }
    let mut current = node.parent();
    while let Some(parent) = current {
        if matches!(parent.kind(), "message" | "oneof" | "service" | "enum")
            && let Some((_, name)) = proto_name(parent, src)
            && let Some(index) = symbols
                .iter()
                .position(|symbol| symbol.name == name && symbol.start <= at && at <= symbol.end)
        {
            return Some(index);
        }
        current = parent.parent();
    }
    owner_at(symbols, at)
}

fn enclosing_name(node: Node, src: &str, kind: &str) -> Option<String> {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.kind() == kind {
            return proto_name(parent, src).map(|(_, name)| name);
        }
        current = parent.parent();
    }
    None
}

fn owner_at(symbols: &[Symbol], line: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, symbol) in symbols.iter().enumerate() {
        if symbol.start <= line && line <= symbol.end {
            best = Some(match best {
                Some(j) if symbols[j].end - symbols[j].start > symbol.end - symbol.start => i,
                Some(j) if symbols[j].end - symbols[j].start == symbol.end - symbol.start => {
                    if symbol.start > symbols[j].start
                        || (symbol.start == symbols[j].start && symbol.kind == "function")
                    {
                        i
                    } else {
                        j
                    }
                }
                Some(j) => j,
                None => i,
            });
        }
    }
    best
}
