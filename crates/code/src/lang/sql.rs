//! SQL tables, views, routines, triggers, indexes, schemas, types and CTEs.
use super::walk::{self, Def, Spec};
use super::{Family, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let (mut symbols, imports) = walk::extract(
        &Spec {
            family: Family::Sql,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
    );
    if mode.deep() {
        attach(root, src, &mut symbols);
    }
    (symbols, imports)
}

pub fn finish_extract(src: &str, symbols: &mut Vec<Symbol>, with_chunks: bool) {
    if !symbols.is_empty() {
        return;
    }
    let end = src.lines().count().max(1);
    let name = fallback_name(src);
    symbols.push(Symbol {
        behavior: String::new(),
        facts: vec![],
        flow: Default::default(),
        http: Default::default(),
        is_test: false,
        name: name.clone(),
        qualified: name,
        kind: "type".into(),
        start: 1,
        end,
        chunks: if with_chunks {
            crate::chunk::from_lines(src, 1, end)
        } else {
            Vec::new()
        },
        calls: Default::default(),
        types: Default::default(),
        param_types: Default::default(),
        return_types: Default::default(),
        implements: Default::default(),
        extends: Default::default(),
        inherits: Default::default(),
        fields: Default::default(),
        writes: Default::default(),
        accesses: Default::default(),
        constructs: Default::default(),
        async_calls: Default::default(),
        data_flows: Default::default(),
        http_calls: Default::default(),
        emits: Default::default(),
        listens_on: Default::default(),
        handles_tool: Default::default(),
        handles_grpc: Default::default(),
        handles_graphql: Default::default(),
        handles_trpc: Default::default(),
        configures: Default::default(),
        resource_depends_on: Default::default(),
        tests: Default::default(),
        signature: src.lines().next().unwrap_or("").trim().to_owned(),
        docstring_bytes: 0,
        body_hash: blake3::hash(src.as_bytes()).to_hex().to_string(),
        legacy_body_hash: blake3::hash(src.as_bytes()).to_hex().to_string().into(),
        similarity_sketch: None,
    });
}

fn fallback_name(src: &str) -> String {
    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            continue;
        }
        if let Some(token) = trimmed
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .find(|part| ident_ok(part))
        {
            return token.to_owned();
        }
    }
    "sql".into()
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "create_table"
        | "create_view"
        | "create_materialized_view"
        | "create_index"
        | "create_schema"
        | "cte" => "type",
        "create_type" => "enum",
        "create_function" | "create_procedure" | "create_trigger" => "function",
        _ => return None,
    };
    let (name_node, name) = sql_name(node, src)?;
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
        "create_table" | "create_view" | "create_schema" | "create_type"
    ) {
        sql_name(node, src).map(|(_, name)| name)
    } else {
        None
    }
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() != "invocation" {
        return None;
    }
    let target = node
        .named_child(0)
        .filter(|n| matches!(n.kind(), "object_reference" | "identifier"))?;
    let (name_node, name) = object_name(target, src)?;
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
            "relation"
            | "from"
            | "join"
            | "insert"
            | "update"
            | "delete"
            | "create_trigger"
            | "create_index"
            | "create_view"
            | "create_materialized_view" => {
                collect_refs(node, src, symbols, false);
            }
            "keyword_references" => {}
            "column_definition" | "constraint" => collect_refs(node, src, symbols, true),
            "invocation" => {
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

fn collect_refs(node: Node, src: &str, symbols: &mut [Symbol], _foreign_key: bool) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "object_reference" || current.kind() == "identifier" {
            if let Some((_, name)) = object_name(current, src)
                && let Some(index) = owner_at(symbols, line(current))
                && symbols[index].name != name
                && let Some(site) = site(&name, "", line(current), 0)
                && symbols[index].types.len() < 256
            {
                symbols[index].types.insert(site);
            }
            if current.kind() == "object_reference" {
                continue;
            }
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn sql_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    if node.kind() == "create_schema" {
        return first_ident(node, src);
    }
    if node.kind() == "create_index" {
        if let Some(name) = node.child_by_field_name("column") {
            // This grammar represents double-quoted index names as literals.
            if name.kind() == "literal"
                && text(name, src).starts_with('"')
                && text(name, src).ends_with('"')
            {
                return clean_ident(name, src);
            }
            return object_name(name, src);
        }
        return first_ident(node, src);
    }
    if node.kind() == "cte" {
        return first_ident(node, src);
    }
    if let Some(reference) = named_child_kind(node, "object_reference") {
        return object_name(reference, src);
    }
    first_ident(node, src)
}

fn object_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    if let Some(name) = node.child_by_field_name("name") {
        return clean_ident(name, src);
    }
    if node.kind() == "identifier" {
        return clean_ident(node, src);
    }
    first_ident(node, src)
}

fn first_ident<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(child.kind(), "identifier" | "object_reference")
            && let Some(found) = object_name(child, src)
        {
            return Some(found);
        }
    }
    None
}

fn named_child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn clean_ident<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let raw = text(node, src).trim();
    let name = raw.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '[' | ']'));
    ident_ok(name).then(|| (node, name.to_owned()))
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
