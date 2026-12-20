//! Sections in generic YAML and document boundaries for Kubernetes manifests.
use super::{SymbolSpec, fragment, node_end_line, parse, symbol, yaml_document};
use crate::{
    lang::text,
    parse::{ExtractMode, Symbol},
};
use anyhow::Result;
use std::borrow::Cow;
use tree_sitter::Node;

pub(super) fn extract(src: &str, lines: &[&str], mode: ExtractMode) -> Result<Vec<Symbol>> {
    let tree = parse(tree_sitter_yaml::LANGUAGE.into(), src)?;
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut symbols = Vec::new();
    for document in root.named_children(&mut cursor) {
        let Some(mapping) = mapping(document) else {
            continue;
        };
        let mut cursor = mapping.walk();
        let pairs = mapping
            .named_children(&mut cursor)
            .filter(|node| matches!(node.kind(), "block_mapping_pair" | "flow_pair"))
            .filter_map(|pair| Some((pair, key(pair.child_by_field_name("key")?, src)?)))
            .collect::<Vec<_>>();
        let has = |name: &str| pairs.iter().any(|(_, key)| key == name);
        if has("apiVersion")
            && has("kind")
            && has("metadata")
            && let Some(resource) = yaml_document(
                lines,
                mapping.start_position().row,
                node_end_line(mapping) - 1,
                mode,
            )
        {
            symbols.push(resource);
            continue;
        }
        for (pair, key) in pairs {
            if pair.has_error()
                || key.is_empty()
                || key.len() > 180
                || key.chars().any(char::is_control)
            {
                continue;
            }
            symbols.push(symbol(
                mode,
                SymbolSpec {
                    name: key.to_string(),
                    qualified: format!("yaml.section.{key}"),
                    kind: "section".into(),
                    start: pair.start_position().row + 1,
                    end: node_end_line(pair),
                    body: fragment(pair, src, lines),
                    signature: format!("section {key}"),
                    dependencies: Vec::new(),
                },
            ));
        }
    }
    Ok(symbols)
}

fn mapping(document: Node) -> Option<Node> {
    if document.kind() != "document" {
        return None;
    }
    let mut cursor = document.walk();
    let container = document
        .named_children(&mut cursor)
        .find(|node| matches!(node.kind(), "block_node" | "flow_node"))?;
    let mut cursor = container.walk();
    container
        .named_children(&mut cursor)
        .find(|node| matches!(node.kind(), "block_mapping" | "flow_mapping"))
}

fn key<'a>(node: Node, src: &'a str) -> Option<Cow<'a, str>> {
    let mut cursor = node.walk();
    let scalar = node.named_children(&mut cursor).find(|node| {
        matches!(
            node.kind(),
            "plain_scalar" | "single_quote_scalar" | "double_quote_scalar"
        )
    })?;
    let spelling = text(scalar, src);
    match scalar.kind() {
        "plain_scalar" => Some(Cow::Borrowed(spelling)),
        "single_quote_scalar" => Some(Cow::Owned(
            spelling
                .strip_prefix('\'')?
                .strip_suffix('\'')?
                .replace("''", "'"),
        )),
        "double_quote_scalar" => serde_json::from_str::<String>(spelling)
            .ok()
            .map(Cow::Owned),
        _ => None,
    }
}
