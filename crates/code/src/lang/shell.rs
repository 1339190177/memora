//! Bash and Zsh function declarations, commands, and literal source paths.
use super::walk::{self, Def, Spec};
use super::{Family, col, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::{BTreeSet, HashMap};
use tree_sitter::Node;

pub(crate) const TOP_LEVEL_SOURCE: &str = "source";

pub fn extract(
    family: Family,
    root: Node,
    src: &str,
    mode: ExtractMode,
) -> (Vec<Symbol>, Vec<Import>) {
    let (aliases, imports) = if mode.relations() {
        commands(root, src)
    } else {
        (BTreeSet::new(), Vec::new())
    };
    let (symbols, _) = walk::extract(
        &Spec {
            family,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node, src: &str| call(node, src, &aliases),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    );
    (symbols, imports)
}

pub(super) fn valid_name(name: &str) -> bool {
    name.len() <= 180
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_-.:+".contains(c))
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    if !matches!(node.kind(), "function_definition") {
        return None;
    }
    let name_node = node.child_by_field_name("name")?;
    Some(Def {
        kind: "function",
        name_node,
        name: text(name_node, src).to_owned(),
        owner: None,
    })
}

fn command(node: Node) -> Option<Node> {
    if node.kind() != "command" {
        return None;
    }
    let name = node.child_by_field_name("name")?.named_child(0)?;
    matches!(name.kind(), "word" | "raw_string" | "string").then_some(name)
}

fn literal<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    let value = text(node, src);
    match node.kind() {
        "word" => Some(value),
        "string" => value.strip_prefix('"')?.strip_suffix('"'),
        "raw_string" => value.strip_prefix('\'')?.strip_suffix('\''),
        _ => None,
    }
}

fn call(node: Node, src: &str, aliases: &BTreeSet<String>) -> Option<Site> {
    let command = command(node)?;
    let name = literal(command, src)?;
    if !valid_name(name)
        || matches!(
            name,
            "source"
                | "alias"
                | "unalias"
                | "builtin"
                | "command"
                | "exec"
                | "eval"
                | "enable"
                | "autoload"
                | "noglob"
        )
        || command.kind() == "word" && aliases.contains(name)
    {
        return None;
    }
    site(name, "", line(command), col(command))
}

fn commands(root: Node, src: &str) -> (BTreeSet<String>, Vec<Import>) {
    let mut aliases = BTreeSet::new();
    let mut imports = Vec::new();
    let mut sources = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(command) = command(node)
            && let Some(name) = literal(command, src)
        {
            let mut cursor = node.walk();
            let mut args = node.children_by_field_name("argument", &mut cursor);
            match name {
                "alias" => {
                    for arg in args {
                        let raw = literal(arg, src).unwrap_or_else(|| text(arg, src));
                        if let Some((name, _)) = raw.split_once('=')
                            && valid_name(name)
                        {
                            aliases.insert(name.to_owned());
                        }
                    }
                }
                "." | "source" => {
                    if let Some(module) = args.next().and_then(|arg| literal(arg, src))
                        && !module.is_empty()
                        && !module.starts_with('-')
                        && module
                            .chars()
                            .all(|c| c.is_alphanumeric() || "_-+./ ".contains(c))
                    {
                        let mut statement = node;
                        if let Some(parent) = node.parent()
                            && parent.kind() == "redirected_statement"
                            && parent.child_by_field_name("body") == Some(node)
                        {
                            statement = parent;
                        }
                        let original = if module.contains('/')
                            && statement
                                .parent()
                                .is_some_and(|parent| parent.kind() == "program")
                        {
                            TOP_LEVEL_SOURCE
                        } else {
                            "*"
                        };
                        sources.push((node, name, command.kind() == "word", module, original));
                    }
                }
                _ => {}
            }
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    for (node, name, unquoted, module, original) in sources {
        if !unquoted || !aliases.contains(name) {
            walk::bind_import(&mut imports, node, module, original, "*");
        }
    }
    imports.sort_by_key(|import| import.line);
    (aliases, imports)
}

pub(crate) struct Functions<T>(HashMap<i64, HashMap<String, Option<T>>>);

impl<T> Default for Functions<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Copy> Functions<T> {
    pub(crate) fn add(&mut self, file: i64, name: &str, qualified: &str, target: T) {
        self.0
            .entry(file)
            .or_default()
            .entry(name.to_owned())
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| (qualified == name).then_some(target));
    }

    /// An explicit source can introduce a function with the same name as a
    /// local definition. A tie or nested declaration prevents static binding.
    pub(crate) fn resolve(
        &self,
        file: i64,
        name: &str,
        sources: impl IntoIterator<Item = i64>,
    ) -> Option<(T, bool)> {
        let mut result = None;
        for candidate in std::iter::once(file).chain(sources.into_iter().filter(|&id| id != file)) {
            if let Some(slot) = self.0.get(&candidate).and_then(|names| names.get(name)) {
                if result.is_some() {
                    return None;
                }
                result = Some(((*slot)?, candidate != file));
            }
        }
        result
    }
}
