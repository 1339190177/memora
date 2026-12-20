use super::super::{
    Family, col, line, site, text,
    walk::{self, Def, Spec},
};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::collections::{BTreeSet, HashSet};
use tree_sitter::Node;

pub(crate) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let module = module_name(root, src);
    let (symbols, imports) = walk::extract(
        &Spec {
            family: Family::Erlang,
            definition,
            owner: |node: Node<'_>, _: &str, _: &str| {
                matches!(node.kind(), "fun_decl" | "record_decl")
                    .then(|| module.map(str::to_owned))
                    .flatten()
            },
            call: |node: Node<'_>, src: &str| call(node, src, module),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    );
    let mut symbols = super::collapse_clauses(symbols);
    let exports = exports(root, src);
    if !exports.is_empty() {
        // Keep the module's public declarations with its signature because
        // the remote linker consumes the same symbols in both export profiles.
        let signature = format!(
            "-export([{}]).",
            exports.into_iter().collect::<Vec<_>>().join(",")
        );
        for symbol in symbols.iter_mut().filter(|symbol| symbol.kind == "module") {
            symbol.signature.push('\n');
            symbol.signature.push_str(&signature);
        }
    }
    (symbols, imports)
}

fn atom<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    if node.kind() != "atom" {
        return None;
    }
    let raw = text(node, src);
    let name = raw
        .strip_prefix('\'')
        .and_then(|raw| raw.strip_suffix('\''))
        .unwrap_or(raw);
    super::name_ok(name).then_some(name)
}

fn module_name<'a>(root: Node, src: &'a str) -> Option<&'a str> {
    let mut cursor = root.walk();
    let mut modules = root
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "module_attribute");
    let declaration = modules.next()?;
    if modules.next().is_some() {
        return None;
    }
    atom(declaration.child_by_field_name("name")?, src)
}

fn arity(node: Node) -> usize {
    let mut cursor = node.walk();
    node.children_by_field_name("args", &mut cursor).count()
}

pub(super) fn function_head(node: Node<'_>) -> Option<(Node<'_>, usize)> {
    if node.kind() != "fun_decl" {
        return None;
    }
    let clause = node.child_by_field_name("clause")?;
    let name = clause.child_by_field_name("name")?;
    Some((name, arity(clause.child_by_field_name("args")?)))
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let (kind, name_node) = match node.kind() {
        "module_attribute" => ("module", node.child_by_field_name("name")?),
        "record_decl" => ("type", node.child_by_field_name("name")?),
        "record_field" if node.parent()?.kind() == "record_decl" => {
            ("field", node.child_by_field_name("name")?)
        }
        "fun_decl" => ("function", function_head(node)?.0),
        _ => return None,
    };
    Some(Def {
        kind,
        name_node,
        name: atom(name_node, src)?.to_owned(),
        owner: None,
    })
}

fn export(node: Node, src: &str) -> Option<String> {
    let name = atom(node.child_by_field_name("fun")?, src)?;
    let value = node
        .child_by_field_name("arity")?
        .child_by_field_name("value")?;
    let arity = text(value, src).parse().ok()?;
    Some(super::callable(name, arity))
}

fn exports(root: Node, src: &str) -> BTreeSet<String> {
    let mut exports = BTreeSet::new();
    let mut cursor = root.walk();
    for child in root
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "export_attribute")
    {
        let mut cursor = child.walk();
        exports.extend(
            child
                .children_by_field_name("funs", &mut cursor)
                .filter_map(|fun| export(fun, src)),
        );
    }
    exports
}

pub(super) fn exports_from_signature(signature: &str) -> HashSet<String> {
    signature
        .lines()
        .filter_map(|line| {
            line.strip_prefix("-export([")
                .and_then(|line| line.strip_suffix("])."))
        })
        .flat_map(|list| list.split(','))
        .map(str::to_owned)
        .collect()
}

fn call(node: Node, src: &str, module: Option<&str>) -> Option<Site> {
    if node.kind() != "call" {
        return None;
    }
    let name = node.child_by_field_name("expr")?;
    let key = super::callable(atom(name, src)?, arity(node.child_by_field_name("args")?));
    let mut receiver = "";
    if let Some(parent) = node.parent()
        && parent.kind() == "remote"
        && parent.child_by_field_name("fun") == Some(node)
    {
        let remote = parent
            .child_by_field_name("module")?
            .child_by_field_name("module")?;
        receiver = if remote.kind() == "macro_call_expr"
            && remote
                .child_by_field_name("name")
                .is_some_and(|name| text(name, src) == "MODULE")
        {
            module?
        } else {
            atom(remote, src)?
        };
    }
    site(&key, receiver, line(name), col(name))
}
