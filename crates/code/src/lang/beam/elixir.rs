use super::super::{
    self as lang, Family, col, line, site, text,
    walk::{self, Def, Spec},
};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::collections::HashMap;
use tree_sitter::Node;

pub(crate) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let aliases = mode.relations().then(|| Aliases::collect(root, src));
    let (symbols, imports) = walk::extract(
        &Spec {
            family: Family::Elixir,
            definition,
            owner: |_: Node<'_>, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, aliases.as_ref()?),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    );
    (super::collapse_clauses(symbols), imports)
}

fn argument_list(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == "arguments")
}

fn arguments(node: Node<'_>) -> impl DoubleEndedIterator<Item = Node<'_>> {
    (0..node.named_child_count())
        .filter_map(move |i| node.named_child(i))
        .filter(|child| !child.is_extra())
}

pub(super) fn module_at<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    if node.kind() != "call" || lang::field(node, "target", src)? != "defmodule" {
        return None;
    }
    let name = arguments(argument_list(node)?).next()?;
    (name.kind() == "alias" && super::name_ok(text(name, src))).then(|| text(name, src))
}

pub(super) fn function_head<'a>(node: Node<'a>, src: &str) -> Option<(Node<'a>, Node<'a>, usize)> {
    if node.kind() != "call"
        || !matches!(
            lang::field(node, "target", src)?,
            "def" | "defp" | "defmacro" | "defmacrop"
        )
    {
        return None;
    }
    let mut head = arguments(argument_list(node)?).next()?;
    if head.kind() == "binary_operator" && lang::field(head, "operator", src) == Some("when") {
        head = head.child_by_field_name("left")?;
    }
    match head.kind() {
        "identifier" => Some((head, head, 0)),
        "call" => {
            let name = head.child_by_field_name("target")?;
            (name.kind() == "identifier").then_some((
                head,
                name,
                arguments(argument_list(head)?).count(),
            ))
        }
        _ => None,
    }
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    if !executable(node, src) {
        return None;
    }
    if let Some(full) = module_at(node, src) {
        return Some(Def {
            kind: "module",
            name_node: arguments(argument_list(node)?).next()?,
            name: full.rsplit('.').next()?.to_owned(),
            owner: None,
        });
    }
    let (_, name, _) = function_head(node, src)?;
    Some(Def {
        kind: "function",
        name_node: name,
        name: text(name, src).to_owned(),
        owner: None,
    })
}

pub(super) fn is_private(signature: &str) -> bool {
    matches!(
        signature.split_whitespace().next(),
        Some("defp" | "defmacrop")
    )
}

fn enclosing_module(node: Node, src: &str) -> Option<String> {
    let mut parent = node.parent();
    let mut modules = Vec::new();
    while let Some(current) = parent {
        if let Some(module) = module_at(current, src) {
            modules.push(module);
        }
        parent = current.parent();
    }
    (!modules.is_empty()).then(|| modules.into_iter().rev().collect::<Vec<_>>().join("."))
}

fn executable(mut node: Node, src: &str) -> bool {
    while let Some(parent) = node.parent() {
        if parent.kind() == "call" && lang::field(parent, "target", src) == Some("quote") {
            return false;
        }
        if parent.kind() == "arguments"
            && let Some(declaration) = parent.parent()
            && function_head(declaration, src).is_some()
            && arguments(parent).next() == Some(node)
        {
            return false;
        }
        node = parent;
    }
    true
}

#[derive(Default)]
struct Aliases {
    scopes: HashMap<usize, Vec<Alias>>,
}

struct Alias {
    end: usize,
    // An alias expression we cannot interpret may bind any name.
    binding: Option<(String, String)>,
}

impl Aliases {
    fn collect(root: Node, src: &str) -> Self {
        let mut aliases = Self::default();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if node.kind() == "call" {
                match lang::field(node, "target", src) {
                    Some("quote") => continue,
                    Some("alias") if executable(node, src) => {
                        if let Some(bindings) = aliases.statement(node, src) {
                            for binding in bindings {
                                aliases.record(node, Some(binding));
                            }
                        } else {
                            aliases.record(node, None);
                        }
                    }
                    Some("defmodule") if executable(node, src) => {
                        if let Some(full) = module_at(node, src)
                            && let Some(first) = full.split('.').next()
                            && let Some(owner) = enclosing_module(node, src)
                        {
                            aliases
                                .record(node, Some((first.to_owned(), format!("{owner}.{first}"))));
                        }
                    }
                    _ => {}
                }
            }
            pending.extend(arguments(node).rev());
        }
        aliases
    }

    fn record(&mut self, node: Node, binding: Option<(String, String)>) {
        if let Some(scope) = node.parent() {
            self.scopes.entry(scope.id()).or_default().push(Alias {
                end: node.end_byte(),
                binding,
            });
        }
    }

    fn statement(&self, node: Node, src: &str) -> Option<Vec<(String, String)>> {
        let list = argument_list(node)?;
        let mut args = arguments(list);
        let target = args.next()?;
        let alias = args.next().and_then(|keywords| {
            arguments(keywords).find_map(|pair| {
                (lang::field(pair, "key", src)?.trim() == "as:")
                    .then(|| pair.child_by_field_name("value"))
                    .flatten()
            })
        });
        let simple = |target: Node, alias: Option<Node>| {
            let raw = text(target, src);
            let local = if let Some(alias) = alias {
                (alias.kind() == "alias").then(|| text(alias, src))?
            } else {
                raw.rsplit('.').next()?
            };
            Some((local.to_owned(), self.expand(node, raw)?))
        };
        if target.kind() == "alias" {
            return Some(vec![simple(target, alias)?]);
        }
        if target.kind() == "dot" && alias.is_none() {
            let prefix = target.child_by_field_name("left")?;
            let group = target.child_by_field_name("right")?;
            if prefix.kind() == "alias" && group.kind() == "tuple" {
                let module = self.expand(node, text(prefix, src))?;
                return arguments(group)
                    .map(|member| {
                        let raw = text(member, src);
                        (member.kind() == "alias").then_some(())?;
                        let local = raw.rsplit('.').next()?;
                        Some((local.to_owned(), format!("{module}.{raw}")))
                    })
                    .collect();
            }
        }
        None
    }

    fn expand(&self, mut node: Node, receiver: &str) -> Option<String> {
        if let Some(absolute) = receiver.strip_prefix("Elixir.") {
            return Some(absolute.to_owned());
        }
        let (head, tail) = receiver.split_once('.').unwrap_or((receiver, ""));
        while let Some(parent) = node.parent() {
            if let Some(aliases) = self.scopes.get(&parent.id()) {
                let visible = aliases.partition_point(|alias| alias.end <= node.start_byte());
                for alias in aliases[..visible].iter().rev() {
                    let (local, module) = alias.binding.as_ref()?;
                    if head == local {
                        return Some(if tail.is_empty() {
                            module.clone()
                        } else {
                            format!("{module}.{tail}")
                        });
                    }
                }
            }
            node = parent;
        }
        Some(receiver.to_owned())
    }
}

fn call(node: Node, src: &str, aliases: &Aliases) -> Option<Site> {
    if node.kind() != "call" || !executable(node, src) {
        return None;
    }
    let target = node.child_by_field_name("target")?;
    let (name, receiver) = match target.kind() {
        "identifier" => (target, String::new()),
        "dot" => {
            let left = target.child_by_field_name("left")?;
            let receiver = if left.kind() == "alias" {
                aliases.expand(node, text(left, src))?
            } else if text(left, src) == "__MODULE__" {
                enclosing_module(node, src)?
            } else {
                return None;
            };
            (target.child_by_field_name("right")?, receiver)
        }
        _ => return None,
    };
    let name_text = text(name, src);
    if matches!(
        name_text,
        "defmodule"
            | "def"
            | "defp"
            | "defmacro"
            | "defmacrop"
            | "defstruct"
            | "alias"
            | "import"
            | "require"
            | "use"
            | "quote"
    ) {
        return None;
    }
    let mut arity = argument_list(node).map_or(0, |args| arguments(args).count());
    if node.parent().is_some_and(|parent| {
        parent.kind() == "binary_operator"
            && lang::field(parent, "operator", src) == Some("|>")
            && parent.child_by_field_name("right") == Some(node)
    }) {
        arity += 1;
    }
    if arguments(node).any(|child| child.kind() == "do_block")
        && argument_list(node)
            .and_then(|args| arguments(args).last())
            .is_none_or(|last| last.kind() != "keywords")
    {
        arity += 1;
    }
    site(
        &super::callable(name_text, arity),
        &receiver,
        line(name),
        col(name),
    )
}
