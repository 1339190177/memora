//! Perl package scopes and calls with a statically named target.
use super::{
    col, docs_before, fingerprint, legacy_fingerprint, line, qualified::in_scope, site, text,
};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Copy)]
struct Scope<'a> {
    package: &'a str,
    caller: Option<usize>,
}

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let bindings = if mode.relations() {
        Bindings::collect(root, src)
    } else {
        Bindings::default()
    };
    let mut symbols = Vec::<(usize, Symbol)>::new();
    let mut pending = vec![(
        root,
        Scope {
            package: "main",
            caller: None,
        },
    )];
    while let Some((node, mut scope)) = pending.pop() {
        if node.kind() == "subroutine_declaration_statement" {
            scope.caller = subroutine(node, src, scope.package).map(|name| {
                let i = symbols.len();
                symbols.push((
                    node.start_byte(),
                    symbol(node, name, scope.package, "function", src, mode),
                ));
                i
            });
        } else if matches!(
            node.kind(),
            "anonymous_subroutine_expression"
                | "anonymous_method_expression"
                | "method_declaration_statement"
        ) {
            scope.caller = None;
        }
        if mode.relations()
            && let Some(caller) = scope.caller
            && symbols[caller].1.calls.len() < 1024
            && let Some(call) = call(node, src, scope.package, &bindings)
        {
            symbols[caller].1.calls.insert(call);
        }

        let mut cursor = node.walk();
        let mut active_package = None;
        let pending_start = pending.len();
        for child in node.named_children(&mut cursor) {
            if matches!(
                child.kind(),
                "package_statement" | "class_statement" | "role_statement"
            ) {
                let name = child.child_by_field_name("name").filter(|&name| {
                    child.kind() == "package_statement" && namespace(text(name, src))
                });
                let package = name.map_or("", |name| text(name, src));
                let module = name.map(|name| {
                    let index = symbols.len();
                    symbols.push((
                        child.start_byte(),
                        symbol(child, name, "", "module", src, mode),
                    ));
                    index
                });
                let mut cursor = child.walk();
                if let Some(body) = child
                    .named_children(&mut cursor)
                    .find(|n| n.kind() == "block")
                {
                    pending.push((body, Scope { package, ..scope }));
                } else {
                    scope.package = package;
                    active_package = module;
                }
            } else {
                pending.push((child, scope));
            }
            if let Some(module) = active_package {
                symbols[module].1.end = node_end_line(child);
            }
        }
        pending[pending_start..].reverse();
    }
    symbols.sort_by_key(|(offset, _)| *offset);
    (
        symbols.into_iter().map(|(_, symbol)| symbol).collect(),
        Vec::new(),
    )
}

fn node_end_line(node: Node) -> usize {
    let end = node.end_position();
    end.row + usize::from(end.column != 0)
}

fn symbol(
    node: Node,
    name_node: Node,
    owner: &str,
    kind: &str,
    src: &str,
    mode: ExtractMode,
) -> Symbol {
    let name = text(name_node, src);
    let (package, name) = if kind == "function" {
        split_target(name, owner)
    } else {
        ("", name)
    };
    let (signature, body_hash) = fingerprint(node, name_node, src, text(name_node, src));
    let legacy_body_hash = legacy_fingerprint(node, name_node, src, text(name_node, src));
    Symbol {
        name: name.to_owned(),
        qualified: in_scope(package, name),
        kind: kind.to_owned(),
        start: line(node),
        end: node_end_line(node),
        chunks: if mode.chunks() {
            crate::chunk::split(node, src, docs_before(node, src))
        } else {
            Vec::new()
        },
        signature,
        body_hash,
        legacy_body_hash: legacy_body_hash.into(),
        ..Symbol::default()
    }
}

fn subroutine<'a>(node: Node<'a>, src: &str, package: &str) -> Option<Node<'a>> {
    if node.child_by_field_name("lexical").is_some() {
        return None;
    }
    node.child_by_field_name("body")?;
    let name = node.child_by_field_name("name")?;
    let (package, short_name) = split_target(text(name, src), package);
    (namespace(package) && identifier(short_name)).then_some(name)
}

#[derive(Default)]
struct Bindings<'a> {
    lexical: HashMap<&'a str, Vec<Range<usize>>>,
    forward: HashSet<&'a str>,
}

impl<'a> Bindings<'a> {
    fn collect(root: Node, src: &'a str) -> Self {
        let mut bindings = Self::default();
        let mut pending = vec![(root, root.end_byte())];
        while let Some((node, mut scope_end)) = pending.pop() {
            if matches!(node.kind(), "block" | "block_statement") {
                scope_end = node.end_byte();
            }
            if node.kind() == "subroutine_declaration_statement"
                && let Some(name) = node.child_by_field_name("name")
            {
                let name = text(name, src);
                if node.child_by_field_name("lexical").is_some()
                    || node.child(0).is_some_and(|token| token.kind() == "our")
                {
                    bindings
                        .lexical
                        .entry(name)
                        .or_default()
                        .push(node.start_byte()..scope_end);
                } else if node.child_by_field_name("body").is_none() {
                    let (_, name) = split_target(name, "main");
                    bindings.forward.insert(name);
                }
            }
            let mut cursor = node.walk();
            pending.extend(
                node.named_children(&mut cursor)
                    .map(|child| (child, scope_end)),
            );
        }
        bindings
    }

    fn shadows(&self, name: &str, site: Node) -> bool {
        self.lexical.get(name).is_some_and(|scopes| {
            scopes
                .iter()
                .any(|scope| scope.contains(&site.start_byte()))
        })
    }
}

fn call(node: Node, src: &str, package: &str, bindings: &Bindings) -> Option<Site> {
    let (target, receiver, name) = match node.kind() {
        "function_call_expression" => {
            let target = node.child_by_field_name("function")?;
            let raw = text(target, src);
            let raw = raw.strip_prefix('&').unwrap_or(raw).trim_start();
            if !raw.contains("::") && bindings.shadows(raw, node) {
                return None;
            }
            let (receiver, name) = split_target(raw, package);
            (target, receiver, name)
        }
        "method_call_expression" => {
            let target = node.child_by_field_name("method")?;
            let invocant = node.child_by_field_name("invocant")?;
            let receiver = match invocant.kind() {
                "bareword" => {
                    let spelling = text(invocant, src);
                    if let Some(receiver) = spelling.strip_suffix("::") {
                        receiver
                    } else {
                        let (_, short_name) = split_target(spelling, package);
                        if (!spelling.contains("::") && bindings.shadows(short_name, node))
                            || bindings.forward.contains(short_name)
                            || matches!(spelling, "STDIN" | "STDOUT" | "STDERR" | "ARGV")
                            || !namespace(package)
                            || !namespace(spelling)
                            || !identifier(text(target, src))
                        {
                            return None;
                        }
                        // A bareword can invoke a subroutine of the same name.
                        // Carry its compilation package to qualified lookup.
                        return site(
                            text(target, src),
                            &format!("{spelling}?{package}"),
                            line(target),
                            col(target),
                        );
                    }
                }
                "func0op_call_expression" if text(invocant, src) == "__PACKAGE__" => package,
                "string_literal" | "interpolated_string_literal" => plain_string(invocant, src)?,
                _ => return None,
            };
            (target, receiver, text(target, src))
        }
        _ => return None,
    };
    if !namespace(receiver) || !identifier(name) || matches!(receiver, "CORE" | "SUPER") {
        return None;
    }
    site(name, receiver, line(target), col(target))
}

pub(super) fn resolve_call<T>(
    receiver: &str,
    name: &str,
    lookup: impl Fn(&str) -> Option<Option<T>>,
) -> Option<T> {
    let package = if let Some((spelling, context)) = receiver.split_once('?') {
        let (owner, subroutine) = split_target(spelling, context);
        if lookup(&in_scope(owner, subroutine)).is_some() {
            return None;
        }
        spelling
    } else {
        receiver
    };
    if !namespace(package) || matches!(package, "CORE" | "SUPER") {
        return None;
    }
    lookup(&in_scope(package, name)).flatten()
}

fn plain_string<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    let raw = text(node, src);
    let quote = raw.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let body = raw.strip_prefix(quote)?.strip_suffix(quote)?;
    let content = node.child_by_field_name("content")?;
    (content.kind() == "string_content" && text(content, src) == body).then_some(body)
}

fn split_target<'a>(name: &'a str, package: &'a str) -> (&'a str, &'a str) {
    match name.rsplit_once("::") {
        Some(("", name)) => ("main", name),
        Some((package, name)) => (package, name),
        None => (package, name),
    }
}

fn namespace(name: &str) -> bool {
    name.len() <= 180 && name.split("::").all(identifier)
}

fn identifier(name: &str) -> bool {
    if name.len() > 180 {
        return false;
    }
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}
