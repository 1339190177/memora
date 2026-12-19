//! COBOL programs, sections, paragraphs, FD/01 records, COPY, CALL and PERFORM.
use super::walk::{self, Def, Spec};
use super::{Family, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::Symbol;
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, with_chunks: bool) -> (Vec<Symbol>, Vec<Import>) {
    let (mut symbols, imports) = walk::extract(
        &Spec {
            family: Family::Cobol,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        with_chunks,
    );
    expand_ranges(root, src, &mut symbols);
    attach_calls(root, src, &mut symbols);
    (symbols, imports)
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    match node.kind() {
        "program_definition" => {
            program_id_node(node).and_then(|name_node| named(name_node, src, "function"))
        }
        "section_header" | "paragraph_header" => {
            let name_node = node.child_by_field_name("name").unwrap_or(node);
            named(name_node, src, "function")
        }
        "file_description" => {
            fd_name(node, src).and_then(|(name_node, _)| named(name_node, src, "type"))
        }
        "data_description" if is_level_01(node, src) => {
            entry_name(node).and_then(|name_node| named(name_node, src, "type"))
        }
        _ => None,
    }
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    if node.kind() == "program_definition" {
        program_id(node, src)
    } else if node.kind() == "section_header" {
        node.child_by_field_name("name")
            .and_then(|n| clean_name(text(n, src)))
            .map(|name| {
                if current.is_empty() || current == name || current.ends_with(&format!("::{name}"))
                {
                    name
                } else {
                    format!("{current}::{name}")
                }
            })
    } else {
        None
    }
}

fn call(node: Node, src: &str) -> Option<Site> {
    match node.kind() {
        "call_statement" => {
            let target = node.child_by_field_name("x")?;
            let name = clean_name(text(target, src))?;
            site(&name, "", line(target), super::col(target))
        }
        "perform_statement_call_proc" => {
            let procedure = node.child_by_field_name("procedure")?;
            let name_node = last_word(procedure).unwrap_or(procedure);
            let name = clean_name(text(name_node, src))?;
            site(&name, "", line(name_node), super::col(name_node))
        }
        _ => None,
    }
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "copy_statement"
            && let Some(book) = node.child_by_field_name("book")
            && let Some(name) = clean_name(text(book, src))
        {
            walk::bind_import(&mut out, node, &name, "*", &name);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

fn named<'a>(node: Node<'a>, src: &'a str, kind: &'static str) -> Option<Def<'a>> {
    let name = clean_name(text(node, src))?;
    Some(Def {
        kind,
        name_node: node,
        name,
        owner: None,
    })
}

fn program_id(node: Node, src: &str) -> Option<String> {
    program_id_node(node).and_then(|name| clean_name(text(name, src)))
}

fn program_id_node(node: Node) -> Option<Node> {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "program_name" {
            return Some(current);
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    None
}

fn expand_ranges(root: Node, _src: &str, symbols: &mut [Symbol]) {
    let file_end = root.end_position().row + 1;
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|&i| (symbols[i].start, symbols[i].end));
    for (pos, &i) in order.iter().enumerate() {
        if symbols[i].kind != "function" {
            continue;
        }
        // Program definitions already span the compilation unit. Sections and
        // paragraphs are header-only nodes, so extend them to the next header.
        if symbols[i].qualified == symbols[i].name && symbols[i].end > symbols[i].start {
            continue;
        }
        let mut end = file_end;
        for &j in order.iter().skip(pos + 1) {
            if symbols[j].kind == "function" && symbols[j].start > symbols[i].start {
                end = symbols[j].start.saturating_sub(1).max(symbols[i].start);
                break;
            }
        }
        symbols[i].end = end.max(symbols[i].end);
    }
}

fn attach_calls(root: Node, src: &str, symbols: &mut [Symbol]) {
    for symbol in symbols.iter_mut() {
        symbol.calls.clear();
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(call) = call(node, src)
            && let Some(index) = owner_at(symbols, call.line)
            && symbols[index].calls.len() < 1024
        {
            symbols[index].calls.insert(call);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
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

fn fd_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "file_description_entry" {
            let word = first_kind(child, "WORD").unwrap_or(child);
            return clean_name(text(word, src)).map(|name| (word, name));
        }
    }
    let _ = src;
    None
}

fn is_level_01(node: Node, src: &str) -> bool {
    first_kind(node, "level_number")
        .map(|level| text(level, src).trim())
        .is_some_and(|level| level == "01" || level == "1")
}

fn entry_name(node: Node) -> Option<Node> {
    first_kind(node, "entry_name")
}

fn first_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn last_word(node: Node) -> Option<Node> {
    let mut found = None;
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == "WORD" {
            found = Some(current);
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    found
}

fn clean_name(raw: &str) -> Option<String> {
    let name = raw
        .trim()
        .trim_end_matches('.')
        .trim()
        .trim_matches(['"', '\'']);
    ident_ok(name).then(|| name.to_owned())
}
