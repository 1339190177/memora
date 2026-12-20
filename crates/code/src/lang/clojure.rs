//! Shared Clojure and ClojureScript forms. Resolve only file-local calls.
use super::walk::{self, Def, Spec};
use super::{Family, col, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::HashSet;
use tree_sitter::Node;

pub fn extract(
    family: Family,
    root: Node,
    src: &str,
    mode: ExtractMode,
) -> (Vec<Symbol>, Vec<Import>) {
    let hidden = mode.relations().then(|| bindings(root, src));
    walk::extract(
        &Spec {
            family,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node, src: &str| call(node, src, hidden.as_ref()?),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    )
}

fn value(node: Node, index: usize) -> Option<Node> {
    let mut cursor = node.walk();
    node.children_by_field_name("value", &mut cursor).nth(index)
}

fn head(node: Node) -> Option<Node> {
    if !matches!(node.kind(), "list_lit" | "anon_fn_lit") {
        return None;
    }
    value(node, 0).filter(|n| n.kind() == "sym_lit")
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    if node.kind() != "list_lit" || node.parent()?.kind() != "source" {
        return None;
    }
    let form = head(node)?;
    if let Some(ns) = form.child_by_field_name("namespace")
        && !matches!(text(ns, src), "clojure.core" | "cljs.core")
    {
        return None;
    }
    let form = text(form.child_by_field_name("name")?, src);
    let kind = match form {
        "defn" | "defn-" | "defmulti" | "defmethod" => "function",
        "defmacro" => "macro",
        "def" | "defonce" => "variable",
        "defrecord" | "deftype" => "type",
        "defprotocol" | "definterface" => "interface",
        _ => return None,
    };
    let symbol = value(node, 1)?;
    if symbol.kind() != "sym_lit" || symbol.child_by_field_name("namespace").is_some() {
        return None;
    }
    let name_node = symbol.child_by_field_name("name")?;
    let name = text(name_node, src);
    let (name, owner) = if form == "defmethod" {
        let dispatch = text(value(node, 2)?, src);
        let label = if dispatch.len() <= 90
            && !dispatch.chars().any(char::is_control)
            && !memora_storage::sensitive(dispatch)
        {
            dispatch.to_owned()
        } else {
            blake3::hash(dispatch.as_bytes()).to_hex().to_string()
        };
        (format!("[{label}]"), Some(name.to_owned()))
    } else {
        (name.to_owned(), None)
    };
    Some(Def {
        name_node,
        name,
        kind,
        owner,
    })
}

fn form_name<'a>(node: Node, src: &'a str) -> &'a str {
    head(node)
        .and_then(|symbol| symbol.child_by_field_name("name"))
        .map_or("", |name| text(name, src))
}

fn letfn_declaration(node: Node, src: &str) -> bool {
    node.parent().is_some_and(|vector| {
        vector.kind() == "vec_lit"
            && vector.parent().is_some_and(|list| {
                form_name(list, src) == "letfn" && value(list, 1) == Some(vector)
            })
    })
}

// Index potentially shadowing bindings once per scope, including names
// inside destructuring patterns.
fn bindings<'a>(root: Node, src: &'a str) -> HashSet<(usize, &'a str)> {
    let mut hidden = HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
        if node.kind() != "list_lit" {
            continue;
        }
        let form = form_name(node, src);
        let multi = value(node, 0).is_some_and(|n| n.kind() == "vec_lit");
        let params = multi
            || letfn_declaration(node, src)
            || matches!(
                form,
                "defn" | "defn-" | "defmacro" | "defmethod" | "fn" | "fn*"
            );
        let locals = matches!(
            form,
            "let"
                | "let*"
                | "loop"
                | "loop*"
                | "if-let"
                | "when-let"
                | "if-some"
                | "when-some"
                | "binding"
                | "for"
                | "doseq"
                | "letfn"
        );
        if !params && !locals {
            continue;
        }
        if matches!(form, "fn" | "fn*")
            && let Some(name) = value(node, 1).filter(|name| name.kind() == "sym_lit")
            && let Some(name) = name.child_by_field_name("name")
        {
            hidden.insert((node.id(), text(name, src)));
        }
        let Some(vector) = node
            .children_by_field_name("value", &mut cursor)
            .find(|v| v.kind() == "vec_lit")
        else {
            continue;
        };
        let mut elements = vector.walk();
        for (index, binding) in vector
            .children_by_field_name("value", &mut elements)
            .enumerate()
        {
            if form == "letfn" {
                if let Some(name) = head(binding).and_then(|name| name.child_by_field_name("name"))
                {
                    hidden.insert((node.id(), text(name, src)));
                }
                continue;
            }
            if locals && index % 2 != 0 {
                continue;
            }
            let mut pattern = vec![binding];
            while let Some(part) = pattern.pop() {
                if part.kind() == "sym_name" {
                    hidden.insert((node.id(), text(part, src)));
                }
                let mut cursor = part.walk();
                pattern.extend(part.named_children(&mut cursor));
            }
        }
    }
    hidden
}

fn call(node: Node, src: &str, hidden: &HashSet<(usize, &str)>) -> Option<Site> {
    let symbol = head(node)?;
    if symbol.child_by_field_name("namespace").is_some() {
        return None;
    }
    let id = symbol.child_by_field_name("name")?;
    let name = text(id, src);
    let mut outer = node;
    while let Some(parent) = outer.parent() {
        outer = parent;
        match parent.kind() {
            "quoting_lit" | "syn_quoting_lit" | "dis_expr" | "meta_lit" | "var_quoting_lit" => {
                return None;
            }
            "list_lit" => {}
            _ => continue,
        }
        if matches!(form_name(parent, src), "quote" | "comment" | "var") {
            return None;
        }
        if hidden.contains(&(parent.id(), name)) {
            return None;
        }
    }
    site(name, "", line(id), col(id))
}
