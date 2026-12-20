//! Lua declarations and file-local table and function calls.
use super::walk::{self, Def, Spec};
use super::{Family, col, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let bindings = mode.relations().then(|| Bindings::collect(root, src));
    walk::extract(
        &Spec {
            family: Family::Lua,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node, src: &str| call(node, src, bindings.as_ref()?),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    )
}

fn target<'tree, 'src>(
    node: Node<'tree>,
    src: &'src str,
) -> Option<(Node<'tree>, Option<&'src str>)> {
    if node.kind() == "identifier" {
        return Some((node, None));
    }
    let field = match node.kind() {
        "dot_index_expression" => "field",
        "method_index_expression" => "method",
        _ => return None,
    };
    let table = node.child_by_field_name("table")?;
    (table.kind() == "identifier")
        .then_some((node.child_by_field_name(field)?, Some(text(table, src))))
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    if node.kind() != "function_declaration" {
        return None;
    }
    let (name_node, owner) = target(node.child_by_field_name("name")?, src)?;
    // A nested table may shadow the file's table of the same name.
    if owner.is_some() && node.parent()?.kind() != "chunk" {
        return None;
    }
    Some(Def {
        name_node,
        name: text(name_node, src).to_owned(),
        kind: "function",
        owner: owner.map(str::to_owned),
    })
}

#[derive(Default)]
struct Bindings<'a> {
    hidden: HashMap<usize, HashSet<&'a str>>,
    tables: HashMap<&'a str, usize>,
    functions: HashSet<(Option<&'a str>, &'a str)>,
    changed_fields: HashSet<(&'a str, &'a str)>,
}

impl<'a> Bindings<'a> {
    fn collect(root: Node, src: &'a str) -> Self {
        let mut bindings = Self::default();
        let mut cursor = root.walk();
        for function in root
            .named_children(&mut cursor)
            .filter(|node| node.kind() == "function_declaration")
        {
            if let Some(name) = function.child_by_field_name("name")
                && let Some((id, table)) = target(name, src)
            {
                bindings.functions.insert((table, text(id, src)));
            }
        }
        let mut stack = vec![(root, root.id())];
        while let Some((node, inherited_scope)) = stack.pop() {
            let scope = if matches!(node.kind(), "function_declaration" | "function_definition") {
                node.id()
            } else {
                inherited_scope
            };
            match node.kind() {
                "parameters" | "for_generic_clause" => {
                    let node = if node.kind() == "parameters" {
                        Some(node)
                    } else {
                        node.named_child(0)
                    };
                    if let Some(node) = node {
                        let mut cursor = node.walk();
                        for id in node
                            .named_children(&mut cursor)
                            .filter(|id| id.kind() == "identifier")
                        {
                            bindings.hide(scope, text(id, src));
                        }
                    }
                }
                "for_numeric_clause" => {
                    if let Some(id) = node
                        .child_by_field_name("name")
                        .or_else(|| node.named_child(0))
                        && id.kind() == "identifier"
                    {
                        bindings.hide(scope, text(id, src));
                    }
                }
                "variable_list" => bindings.observe_variables(root, scope, node, src),
                "function_declaration" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        if name.kind() == "method_index_expression" {
                            bindings.hide(scope, "self");
                        }
                        if inherited_scope != root.id() && name.kind() == "identifier" {
                            bindings.hide(inherited_scope, text(name, src));
                        }
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor).map(|child| (child, scope)));
        }
        bindings
    }

    fn observe_variables(&mut self, root: Node, scope: usize, list: Node, src: &'a str) {
        let assignment = list
            .parent()
            .filter(|parent| parent.kind() == "assignment_statement");
        let is_local = list.parent().is_some_and(|parent| {
            parent.kind() == "variable_declaration"
                || parent
                    .parent()
                    .is_some_and(|grandparent| grandparent.kind() == "variable_declaration")
        });
        let mut cursor = list.walk();
        for variable in list.children_by_field_name("name", &mut cursor) {
            if variable.kind() != "identifier" {
                if let Some((field, Some(table))) = target(variable, src) {
                    self.changed_fields.insert((table, text(field, src)));
                } else if let Some(table) = variable.child_by_field_name("table")
                    && table.kind() == "identifier"
                {
                    self.hide(root.id(), text(table, src));
                }
                continue;
            }
            let name = text(variable, src);
            let file_table = assignment.filter(|assignment| {
                is_local
                    && list.named_child_count() == 1
                    && assignment.parent().and_then(|decl| decl.parent()) == Some(root)
                    && assignment.named_child(1).is_some_and(|values| {
                        values.named_child_count() == 1
                            && values
                                .named_child(0)
                                .is_some_and(|value| value.kind() == "table_constructor")
                    })
            });
            if let Some(assignment) = file_table {
                if self.tables.insert(name, assignment.start_byte()).is_some() {
                    self.hide(scope, name);
                }
            } else {
                self.hide(scope, name);
                if assignment.is_some() && !is_local {
                    self.hide(root.id(), name);
                }
            }
        }
    }

    fn hide(&mut self, scope: usize, name: &'a str) {
        self.hidden.entry(scope).or_default().insert(name);
    }

    fn visible(&self, mut node: Node, name: &str) -> bool {
        while let Some(parent) = node.parent() {
            if self
                .hidden
                .get(&parent.id())
                .is_some_and(|names| names.contains(name))
            {
                return false;
            }
            node = parent;
        }
        true
    }
}

fn call(node: Node, src: &str, bindings: &Bindings<'_>) -> Option<Site> {
    if node.kind() != "function_call" {
        return None;
    }
    let (id, receiver) = target(node.child_by_field_name("name")?, src)?;
    let name = text(id, src);
    if !bindings.functions.contains(&(receiver, name)) {
        return None;
    }
    if let Some(table) = receiver {
        if !bindings.visible(node, table)
            || bindings.changed_fields.contains(&(table, name))
            || bindings
                .tables
                .get(table)
                .is_none_or(|&at| at >= node.start_byte())
        {
            return None;
        }
    } else if !bindings.visible(node, name) {
        return None;
    }
    site(name, receiver.unwrap_or_default(), line(id), col(id))
}
