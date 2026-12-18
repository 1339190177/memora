use anyhow::{Context, Result};
use std::{collections::BTreeSet, path::Path};
use tree_sitter::{Language, Node, Parser};

pub fn grammar(path: &Path) -> Option<Language> {
    Some(match path.extension()?.to_str()? {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "js" | "jsx" | "cjs" | "mjs" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        _ => return None,
    })
}

pub struct Symbol {
    pub name: String,
    pub qualified: String,
    pub kind: &'static str,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub calls: BTreeSet<String>,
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
fn called(mut node: Node) -> Option<Node> {
    node = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    loop {
        node = match node.kind() {
            "field_expression" => node.child_by_field_name("field")?,
            "scoped_identifier" => node.child_by_field_name("name")?,
            "member_expression" => node.child_by_field_name("property")?,
            "attribute" => node.child_by_field_name("attribute")?,
            "generic_function" => node.child_by_field_name("function")?,
            "identifier" | "field_identifier" | "type_identifier" => return Some(node),
            _ => return None,
        }
    }
}
pub fn extract(language: Language, src: &str) -> Result<Vec<Symbol>> {
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    let tree = parser.parse(src, None).context("incomplete code parse")?;
    let mut symbols: Vec<Symbol> = vec![];
    // An explicit stack also handles very deeply nested generated expressions.
    let mut stack = vec![(tree.root_node(), String::new(), None::<usize>)];
    while let Some((node, mut owner, mut parent)) = stack.pop() {
        if let Some(i) = parent
            && let Some(call) = called(node)
            && symbols[i].calls.len() < 128
        {
            symbols[i].calls.insert(text(call, src).to_owned());
        }
        if node.kind() == "impl_item"
            && let Some(ty) = node.child_by_field_name("type")
        {
            owner = text(ty, src).to_owned();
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
            let mut start = node;
            while let Some(prev) = start.prev_named_sibling() {
                if !matches!(prev.kind(), "comment" | "line_comment" | "block_comment")
                    || prev.end_position().row + 1 < start.start_position().row
                {
                    break;
                }
                start = prev;
            }
            let body = &src[start.start_byte()..node.end_byte()];
            symbols.push(Symbol {
                name: name.into(),
                qualified: owner.clone(),
                kind,
                start: node.start_position().row + 1,
                end: node.end_position().row + 1,
                text: body
                    .lines()
                    .filter(|line| !memora_memory::sensitive(line))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .chars()
                    .take(16000)
                    .collect(),
                calls: BTreeSet::new(),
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
    Ok(symbols)
}
