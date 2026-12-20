//! HCL declarations and expression references without evaluating Terraform.
use super::{SymbolSpec, block_body, fragment, node_end_line, parse, site, symbol};
use crate::{
    graph::Site,
    lang::{col, line, text},
    parse::{ExtractMode, Symbol},
};
use anyhow::Result;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

pub(crate) const RECEIVER: &str = "terraform";

pub(super) fn extract(path: &Path, source: &str, mode: ExtractMode) -> Result<Vec<Symbol>> {
    let tree = parse(tree_sitter_hcl::LANGUAGE.into(), source)?;
    let root = tree.root_node();
    let lines = source.lines().collect::<Vec<_>>();
    let mut symbols = Vec::new();
    if let Some(body) = child(root, "body") {
        let mut cursor = body.walk();
        for node in body.named_children(&mut cursor) {
            match node.kind() {
                "block" => add_block(node, source, &lines, mode, &mut symbols),
                "attribute" => {
                    if let Some(setting) = attribute(node, "setting", source, &lines, mode) {
                        symbols.push(setting);
                    }
                }
                _ => {}
            }
        }
    }
    if symbols.is_empty() && !source.trim().is_empty() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("terraform");
        symbols.push(symbol(
            mode,
            SymbolSpec {
                name: name.to_owned(),
                qualified: format!("terraform.file.{name}"),
                kind: "config".into(),
                start: 1,
                end: lines.len(),
                body: block_body(&lines, 0, lines.len() - 1),
                signature: "terraform file".into(),
                dependencies: Vec::new(),
            },
        ));
    }
    Ok(symbols)
}

fn child<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|node| node.kind() == kind)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn add_block(
    node: Node,
    source: &str,
    lines: &[&str],
    mode: ExtractMode,
    symbols: &mut Vec<Symbol>,
) {
    let Some(block_start) = child(node, "block_start") else {
        return;
    };
    let Some(block_end) = child(node, "block_end") else {
        return;
    };
    if block_start.is_missing() || block_end.is_missing() {
        return;
    }
    let mut cursor = node.walk();
    let mut header = node
        .named_children(&mut cursor)
        .take_while(|child| *child != block_start)
        .filter(|child| child.kind() != "comment")
        .map(|node| text(node, source).trim_matches('"'));
    let Some(keyword) = header.next().filter(|name| identifier(name)) else {
        return;
    };
    let labels = header.collect::<Vec<_>>();
    if labels.len() > 8 || labels.iter().any(|label| !identifier(label)) {
        return;
    }
    let name = labels.last().copied().unwrap_or("block");
    let suffix = if labels.is_empty() {
        "block".to_owned()
    } else {
        labels.join(".")
    };
    let qualified = format!("terraform.{keyword}.{suffix}");
    let body = child(node, "body");
    let deps = if mode.relations() && keyword != "locals" {
        body.map_or_else(Vec::new, |body| references(body, source))
    } else {
        Vec::new()
    };
    let kind = if matches!(keyword, "resource" | "data" | "module") {
        "resource"
    } else {
        "config"
    };
    let mut block = symbol(
        mode,
        SymbolSpec {
            name: name.to_owned(),
            qualified,
            kind: kind.into(),
            start: line(node),
            end: node_end_line(node),
            body: fragment(node, source, lines),
            signature: format!("{keyword} {suffix}"),
            dependencies: deps,
        },
    );
    if mode.relations() {
        let config = reference_name(&block.qualified).unwrap_or_else(|| {
            block
                .qualified
                .strip_prefix("terraform.")
                .unwrap_or(&block.qualified)
                .to_owned()
        });
        block.configures.insert(site(config, RECEIVER, line(node)));
    }
    symbols.push(block);
    if keyword == "locals"
        && let Some(body) = body
    {
        let mut cursor = body.walk();
        for node in body
            .named_children(&mut cursor)
            .filter(|node| node.kind() == "attribute")
        {
            if let Some(local) = attribute(node, "locals", source, lines, mode) {
                symbols.push(local);
            }
        }
    }
}

fn attribute(
    node: Node,
    scope: &str,
    source: &str,
    lines: &[&str],
    mode: ExtractMode,
) -> Option<Symbol> {
    let name = text(child(node, "identifier")?, source);
    let value = child(node, "expression")?;
    if !identifier(name) || value.is_missing() {
        return None;
    }
    Some(symbol(
        mode,
        SymbolSpec {
            name: name.to_owned(),
            qualified: format!("terraform.{scope}.{name}"),
            kind: if scope == "setting" {
                "setting"
            } else {
                "config"
            }
            .into(),
            start: line(node),
            end: node_end_line(node),
            body: fragment(node, source, lines),
            signature: format!("{scope} {name}"),
            dependencies: if mode.relations() {
                references(value, source)
            } else {
                Vec::new()
            },
        },
    ))
}

fn references(root: Node, source: &str) -> Vec<Site> {
    let mut refs = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "variable_expr"
            && let Some((start, address)) = traversal(node, source)
        {
            let mut edge = site(address, RECEIVER, line(start));
            edge.col = col(start);
            refs.insert(edge);
            if refs.len() == 1024 {
                break;
            }
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    refs.into_iter().collect()
}

fn traversal<'a>(node: Node<'a>, source: &str) -> Option<(Node<'a>, String)> {
    let start = child(node, "identifier")?;
    let base = text(start, source);
    if !identifier(base)
        || matches!(base, "count" | "each" | "path" | "self" | "terraform")
        || shadows(node, base, source)
    {
        return None;
    }
    let mut next = node;
    let mut address = base.to_owned();
    for _ in 0..if base == "data" { 2 } else { 1 } {
        next = next.next_named_sibling()?;
        while next.kind() == "comment" {
            next = next.next_named_sibling()?;
        }
        if next.kind() != "get_attr" {
            return None;
        }
        let name = text(child(next, "identifier")?, source);
        if !identifier(name) {
            return None;
        }
        address.push('.');
        address.push_str(name);
    }
    Some((start, address))
}

fn shadows(node: Node, name: &str, source: &str) -> bool {
    let mut parent = node.parent();
    while let Some(scope) = parent {
        if matches!(
            scope.kind(),
            "for_tuple_expr" | "for_object_expr" | "template_for"
        ) && let Some(header) =
            child(scope, "for_intro").or_else(|| child(scope, "template_for_start"))
            && header.end_byte() <= node.start_byte()
        {
            let mut cursor = header.walk();
            if header
                .named_children(&mut cursor)
                .any(|node| node.kind() == "identifier" && text(node, source) == name)
            {
                return true;
            }
        }
        parent = scope.parent();
    }
    false
}

fn reference_name(qualified: &str) -> Option<String> {
    let (kind, name) = qualified.strip_prefix("terraform.")?.split_once('.')?;
    Some(match kind {
        "resource" if name.contains('.') => name.to_owned(),
        "variable" => format!("var.{name}"),
        "locals" if name != "block" => format!("local.{name}"),
        "data" if name.contains('.') => format!("data.{name}"),
        "module" => format!("module.{name}"),
        _ => return None,
    })
}

/// Terraform resolves resource addresses within a module directory. Duplicate
/// addresses in that directory are ambiguous across all graph profiles.
type Addresses<T> = HashMap<String, Option<T>>;

pub(crate) struct Targets<T> {
    terraform: HashMap<PathBuf, Addresses<T>>,
    hcl: HashMap<PathBuf, Addresses<T>>,
}

impl<T> Default for Targets<T> {
    fn default() -> Self {
        Self {
            terraform: HashMap::new(),
            hcl: HashMap::new(),
        }
    }
}

impl<T: Copy> Targets<T> {
    pub(crate) fn add(&mut self, path: &Path, qualified: &str, value: T) {
        if !qualified.starts_with("terraform.") || super::cache_kind(path) != Some("terraform") {
            return;
        }
        if let Some(address) = reference_name(qualified) {
            let modules = if is_hcl(path) {
                &mut self.hcl
            } else {
                &mut self.terraform
            };
            modules
                .entry(module(path).to_owned())
                .or_default()
                .entry(address)
                .and_modify(|candidate| *candidate = None)
                .or_insert(Some(value));
        }
    }

    pub(crate) fn resolve(&self, path: &Path, address: &str) -> Option<T> {
        let modules = if is_hcl(path) {
            &self.hcl
        } else {
            &self.terraform
        };
        modules.get(module(path))?.get(address).copied().flatten()
    }
}

fn module(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

fn is_hcl(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("hcl"))
}
