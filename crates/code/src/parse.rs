mod facts;
mod http;
mod types;
use crate::graph::Site;
use crate::lang::{self, Family};
use anyhow::{Context, Result};
use std::{collections::BTreeSet, path::Path};
use tree_sitter::{Language, Node, Parser};

pub fn grammar(path: &Path) -> Option<Language> {
    lang::grammar(path)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Symbol {
    #[serde(default)]
    pub(crate) facts: Vec<facts::Fact>,
    #[serde(default)]
    pub(crate) flow: facts::Flow,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub chunks: Vec<crate::chunk::Chunk>,
    pub is_test: bool,
    pub http: http::Http,
    pub calls: BTreeSet<Site>,
    /// Parameter, return, field and alias type references.
    #[serde(default)]
    pub types: BTreeSet<Site>,
    /// Trait, interface, superclass or embedded-type implementations.
    #[serde(default)]
    pub implements: BTreeSet<Site>,
    /// Field reads that are not themselves call targets.
    #[serde(default)]
    pub fields: BTreeSet<Site>,
    /// Name-based test links collected at parse time. Call-based TESTS edges
    /// are added after the call graph is resolved.
    #[serde(default)]
    pub tests: BTreeSet<Site>,
    /// First declaration line, used by semantic diff. Absent on legacy blobs.
    #[serde(default)]
    pub signature: String,
    /// Hash of the definition with the declared name and recursive call
    /// targets masked, so a rename keeps the same body identity. Absent on
    /// legacy blobs.
    #[serde(default)]
    pub body_hash: String,
}

fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}
fn definition(node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "function_item"
        | "function_signature_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "method_signature" => "function",
        "variable_declarator"
            if matches!(
                node.child_by_field_name("value")?.kind(),
                "arrow_function" | "function_expression"
            ) =>
        {
            "function"
        }
        "struct_item" | "class_definition" | "class_declaration" | "abstract_class_declaration" => {
            "type"
        }
        "trait_item" | "interface_declaration" => "interface",
        "enum_item" | "enum_declaration" => "enum",
        "type_item" | "type_alias_declaration" => "alias",
        "macro_definition" => "macro",
        "const_item" | "static_item" => "constant",
        _ => return None,
    })
}
fn called(
    node: Node,
    src: &str,
    types: &types::Types,
    server: &http::Server,
    owner: &str,
) -> Option<Site> {
    let mut function = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    while function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    let mut inference = None;
    let (name, receiver) = match function.kind() {
        "identifier" | "type_identifier" => (function, ""),
        kind => {
            let (method, object) = match kind {
                "field_expression" => ("field", "value"),
                "member_expression" => ("property", "object"),
                "scoped_identifier" => ("name", "path"),
                "attribute" => ("attribute", "object"),
                _ => return None,
            };
            let receiver = text(function.child_by_field_name(object)?, src);
            // Chained calls may contain literals or entire closures. Only
            // persist a receiver when the expression is a plain name.
            let separator = if kind == "attribute" { "." } else { "::" };
            let simple = receiver.split(separator).all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            });
            let scope = if simple { receiver } else { "*" };
            (function.child_by_field_name(method)?, scope)
        }
    };
    let ident = text(name, src);
    if ident.len() > 180 || receiver.len() > 180 {
        return None;
    }
    if matches!(
        function.kind(),
        "field_expression" | "member_expression" | "attribute"
    ) && receiver != "self"
        && receiver != "this"
        && receiver != "Self"
    {
        let object = function
            .child_by_field_name("value")
            .or_else(|| function.child_by_field_name("object"));
        if let Some(object) = object {
            inference = types.receiver(object, src, owner, server);
        }
    }
    Some(Site {
        inference: inference.as_ref().map(|i| i.1.to_owned()),
        inferred_type: inference.as_ref().map(|i| i.0.clone()),
        name: ident.into(),
        receiver: receiver.into(),
        line: name.start_position().row + 1,
        col: name.start_position().column + 1,
    })
}
pub fn extract_path(
    path: &Path,
    src: &str,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>, Vec<TraitImpl>)> {
    let language = grammar(path).context("unsupported tracked source")?;
    let family = Family::of(path).context("unsupported tracked source")?;
    extract(language, family, src)
}

fn short_type(raw: &str) -> String {
    raw.split('<')
        .next()
        .unwrap_or(raw)
        .rsplit("::")
        .next()
        .unwrap_or(raw)
        .trim()
        .to_owned()
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TraitImpl {
    pub trait_name: String,
    pub type_name: String,
    pub line: usize,
}

pub fn extract(
    language: Language,
    family: Family,
    src: &str,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>, Vec<TraitImpl>)> {
    extract_with(language, family, src, true)
}

/// Revision graphs only need symbols, calls, imports, impls and structural hashes.
pub fn extract_graph(
    language: Language,
    family: Family,
    src: &str,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>, Vec<TraitImpl>)> {
    extract_with(language, family, src, false)
}

fn extract_with(
    language: Language,
    family: Family,
    src: &str,
    with_chunks: bool,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>, Vec<TraitImpl>)> {
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    let tree = parser.parse(src, None).context("incomplete code parse")?;
    if !family.legacy() {
        let (symbols, imports) = lang::extract_new(family, tree.root_node(), src, with_chunks);
        return Ok((symbols, imports, trait_impls(tree.root_node(), src)));
    }
    let server = http::Server::collect(tree.root_node(), src);
    let types = types::Types::collect(tree.root_node(), src);
    let mut symbols: Vec<Symbol> = vec![];
    // An explicit stack also handles very deeply nested generated expressions.
    let mut stack = vec![(tree.root_node(), String::new(), None::<usize>)];
    while let Some((node, mut owner, mut parent)) = stack.pop() {
        if let Some(i) = parent
            && let Some(call) = called(node, src, &types, &server, &symbols[i].qualified)
            && symbols[i].calls.len() < 1024
        {
            let symbol = &mut symbols[i];
            if node.kind() == "macro_invocation"
                && call.name == "json"
                && let Some(value) = http::json_value(node, src, &types, &symbol.qualified)
            {
                server.record(&mut symbol.http, node, src, &symbol.qualified, &value);
                symbol.calls.insert(value);
            }
            server.record(&mut symbol.http, node, src, &symbol.qualified, &call);
            symbol.calls.insert(call);
        }
        if node.kind() == "impl_item"
            && let Some(ty) = node.child_by_field_name("type")
        {
            owner = short_type(text(ty, src));
        }
        if let Some(kind) = definition(node)
            && let Some(id) = node.child_by_field_name("name")
        {
            let name = text(id, src);
            if name.is_empty() || name.len() > 180 {
                continue;
            }
            owner = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}::{name}")
            };
            if owner.len() > 512 {
                continue;
            }
            parent = Some(symbols.len());
            let mut is_test = name.starts_with("test_") || name.ends_with("_test");
            let mut attr = node.prev_named_sibling();
            while let Some(a) = attr.filter(|a| a.kind() == "attribute_item") {
                let label = text(a, src).split(['(', ']']).next().unwrap_or("");
                is_test |= label == "#[test" || label.ends_with("::test");
                attr = a.prev_named_sibling();
            }
            let chunks = if with_chunks {
                let mut start = node;
                while let Some(prev) = start.prev_named_sibling() {
                    if !matches!(prev.kind(), "comment" | "line_comment" | "block_comment")
                        || prev.end_position().row + 1 < start.start_position().row
                    {
                        break;
                    }
                    start = prev;
                }
                let docs = src[start.start_byte()..node.start_byte()].trim();
                crate::chunk::split(node, src, docs)
            } else {
                Vec::new()
            };
            let (signature, body_hash) = fingerprint(node, src, name);
            let (facts, flow) =
                if with_chunks && family == Family::Rust && node.kind() == "function_item" {
                    facts::collect(node, src, is_test)
                } else {
                    Default::default()
                };
            symbols.push(Symbol {
                facts,
                flow,
                http: Default::default(),
                is_test,
                name: name.into(),
                qualified: owner.clone(),
                kind: kind.into(),
                start: node.start_position().row + 1,
                end: node.end_position().row + 1,
                chunks,
                calls: BTreeSet::new(),
                types: BTreeSet::new(),
                implements: BTreeSet::new(),
                fields: BTreeSet::new(),
                tests: BTreeSet::new(),
                signature,
                body_hash,
            });
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.named_child_count() > 0 {
                stack.push((child, owner.clone(), parent));
            }
        }
    }
    symbols.sort_by_key(|s| s.start);
    lang::semantic::attach(family, tree.root_node(), src, &mut symbols);
    Ok((
        symbols,
        crate::imports::extract(tree.root_node(), src),
        trait_impls(tree.root_node(), src),
    ))
}

fn trait_impls(root: Node, src: &str) -> Vec<TraitImpl> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "impl_item" => {
                if let (Some(tr), Some(ty)) = (
                    node.child_by_field_name("trait"),
                    node.child_by_field_name("type"),
                ) {
                    let trait_name = text(tr, src)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .trim();
                    let type_name = text(ty, src)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !trait_name.is_empty()
                        && !type_name.is_empty()
                        && trait_name.len() <= 180
                        && type_name.len() <= 180
                    {
                        out.push(TraitImpl {
                            trait_name: trait_name.into(),
                            type_name: type_name.into(),
                            line: node.start_position().row + 1,
                        });
                    }
                }
            }
            "class_definition" => {
                if let (Some(name), Some(supers)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("superclasses"),
                ) {
                    let type_name = text(name, src);
                    let mut cursor = supers.walk();
                    for child in supers.named_children(&mut cursor) {
                        let trait_name = text(child, src)
                            .split('(')
                            .next()
                            .unwrap_or("")
                            .rsplit('.')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !trait_name.is_empty() && trait_name.len() <= 180 {
                            out.push(TraitImpl {
                                trait_name: trait_name.into(),
                                type_name: type_name.into(),
                                line: node.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let type_name = text(name, src);
                    if let Some(heritage) = node.child_by_field_name("heritage").or_else(|| {
                        let mut cursor = node.walk();
                        node.named_children(&mut cursor)
                            .find(|c| c.kind() == "class_heritage")
                    }) {
                        let raw = text(heritage, src);
                        for part in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
                            if part.is_empty() || matches!(part, "extends" | "implements" | "class")
                            {
                                continue;
                            }
                            out.push(TraitImpl {
                                trait_name: part.into(),
                                type_name: type_name.into(),
                                line: node.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

fn identifier_token(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "field_identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "shorthand_field_identifier"
            | "type_identifier"
    )
}

fn call_target_ident(node: Node) -> Option<Node> {
    let mut function = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    while function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    match function.kind() {
        "identifier" | "type_identifier" => Some(function),
        "field_expression" => function.child_by_field_name("field"),
        "member_expression" => function.child_by_field_name("property"),
        "scoped_identifier" => function.child_by_field_name("name"),
        "attribute" => function.child_by_field_name("attribute"),
        _ => None,
    }
}

fn fingerprint(node: Node, src: &str, name: &str) -> (String, String) {
    let signature = declaration(node, src);
    let start = node.start_byte();
    let mut ranges = Vec::new();
    if let Some(declared) = node.child_by_field_name("name")
        && text(declared, src) == name
    {
        ranges.push((declared.start_byte(), declared.end_byte()));
    }
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if let Some(target) = call_target_ident(current)
            && identifier_token(target.kind())
            && text(target, src) == name
        {
            ranges.push((target.start_byte(), target.end_byte()));
        }
        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            stack.push(child);
        }
    }
    ranges.sort_unstable();
    ranges.dedup();
    let mut masked = text(node, src).to_owned();
    for (from, to) in ranges.into_iter().rev() {
        let rel_from = from.saturating_sub(start);
        let rel_to = to.saturating_sub(start);
        if rel_to <= masked.len() && masked.get(rel_from..rel_to) == Some(name) {
            // A sentinel that cannot appear as a source identifier, so a body
            // edit that replaces a self-call with `_` still changes the hash.
            masked.replace_range(rel_from..rel_to, "\u{1e}");
        }
    }
    (
        signature,
        blake3::hash(masked.as_bytes()).to_hex().to_string(),
    )
}

fn body_node(node: Node) -> Option<Node> {
    if let Some(body) = node.child_by_field_name("body") {
        return Some(body);
    }
    if node.kind() == "variable_declarator"
        && let Some(value) = node.child_by_field_name("value")
    {
        return value.child_by_field_name("body");
    }
    None
}

fn declaration(node: Node, src: &str) -> String {
    let raw = text(node, src);
    let header = if let Some(body) = body_node(node) {
        src[node.start_byte()..body.start_byte()].trim()
    } else {
        raw.trim().trim_end_matches(';').trim()
    };
    header.split_whitespace().collect::<Vec<_>>().join(" ")
}
