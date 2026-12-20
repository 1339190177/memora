//! Syntactic bindings that can hide a file or import name. The shallow linker
//! gives up for the enclosing definition when a binding could hide a target.
use super::{Symbol, text};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Bindings<'src> {
    names: HashMap<Option<usize>, HashSet<&'src str>>,
    parents: Vec<Option<usize>>,
}

impl<'src> Bindings<'src> {
    pub(crate) fn enter(&mut self, parent: Option<usize>) {
        self.parents.push(parent);
    }

    pub(crate) fn observe(&mut self, scope: Option<usize>, node: Node, src: &'src str) {
        let fields: &[&str] = match node.kind() {
            "parameters" | "lambda_parameters" | "closure_parameters" => {
                self.collect(scope, node, src);
                return;
            }
            "parameter" | "required_parameter" | "optional_parameter" => &["pattern", "name"],
            "parameter_declaration" | "formal_parameter" => &["name", "declarator"],
            "default_parameter" | "typed_default_parameter" | "keyword_parameter" => &["name"],
            "let_declaration" => &["pattern"],
            "variable_declarator" => {
                if node
                    .child_by_field_name("value")
                    .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression"))
                {
                    return;
                }
                &["name"]
            }
            "assignment" | "assignment_expression" | "short_var_declaration" | "for_statement" => {
                &["left"]
            }
            _ => return,
        };
        for name in fields {
            let mut cursor = node.walk();
            for pattern in node.children_by_field_name(name, &mut cursor) {
                self.collect(scope, pattern, src);
            }
        }
    }

    fn collect(&mut self, scope: Option<usize>, node: Node, src: &'src str) {
        let mut stack = vec![node];
        while let Some(pattern) = stack.pop() {
            match pattern.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => {
                    self.names
                        .entry(scope)
                        .or_default()
                        .insert(text(pattern, src));
                }
                "parameters"
                | "lambda_parameters"
                | "closure_parameters"
                | "expression_list"
                | "tuple_pattern"
                | "tuple"
                | "pattern_list"
                | "array_pattern"
                | "object_pattern"
                | "list_pattern"
                | "rest_pattern"
                | "list_splat_pattern"
                | "dictionary_splat_pattern"
                | "reference_pattern"
                | "mut_pattern"
                | "pointer_declarator" => {
                    let mut cursor = pattern.walk();
                    stack.extend(pattern.named_children(&mut cursor));
                }
                "pair_pattern" | "assignment_pattern" | "typed_parameter" => {
                    if let Some(name) = pattern
                        .child_by_field_name("value")
                        .or_else(|| pattern.child_by_field_name("left"))
                        .or_else(|| pattern.named_child(0))
                    {
                        stack.push(name);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn prune(self, symbols: &mut [Symbol]) {
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let visible = |name: &str| {
                let mut scope = Some(index);
                loop {
                    if self
                        .names
                        .get(&scope)
                        .is_some_and(|names| names.contains(name))
                    {
                        return false;
                    }
                    let Some(index) = scope else { return true };
                    scope = self.parents[index];
                }
            };
            let keep = |site: &crate::graph::Site| {
                if crate::lang::jvm::index::typed(site.inference.as_deref()) {
                    true
                } else if site.receiver.is_empty() {
                    visible(&site.name)
                } else if site.inference.as_deref() == Some("syntactic_scope") {
                    true // Rust's type/module namespace is separate from value bindings.
                } else {
                    visible(site.receiver.split('.').next().unwrap_or(&site.receiver))
                }
            };
            symbol.calls.retain(keep);
            symbol.constructs.retain(keep);
        }
    }
}
