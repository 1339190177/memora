//! Syntactic bindings that can hide a file or import name. The shallow linker
//! gives up for the enclosing definition when a binding could hide a target.
use super::{Family, Symbol, text};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Bindings<'src> {
    names: HashMap<Option<usize>, HashSet<&'src str>>,
    python_names: HashMap<Option<usize>, HashSet<&'src str>>,
    parents: Vec<Option<usize>>,
}

impl<'src> Bindings<'src> {
    pub(crate) fn enter(&mut self, parent: Option<usize>) {
        self.parents.push(parent);
    }

    pub(crate) fn observe(&mut self, scope: Option<usize>, node: Node, src: &'src str) {
        let fields: &[&str] = match node.kind() {
            "parameters" | "lambda_parameters" | "closure_parameters" => {
                Self::collect(&mut self.names, scope, node, src);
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
                Self::collect(&mut self.names, scope, pattern, src);
            }
        }
    }

    pub(crate) fn observe_python(&mut self, scope: Option<usize>, node: Node, src: &'src str) {
        let pattern = match node.kind() {
            "wildcard_import" => {
                self.python_names.entry(scope).or_default().insert("*");
                return;
            }
            "import_statement" | "import_from_statement"
                if node
                    .parent()
                    .is_some_and(|parent| parent.kind() != "module") =>
            {
                // The project import index includes direct module imports.
                // A local or conditional binding prevents that fallback.
                let names = self.python_names.entry(scope).or_default();
                let mut cursor = node.walk();
                for item in node.children_by_field_name("name", &mut cursor) {
                    let local = item
                        .child_by_field_name("alias")
                        .map(|alias| text(alias, src))
                        .or_else(|| text(item, src).split('.').next());
                    if let Some(local) = local {
                        names.insert(local);
                    }
                }
                return;
            }
            "augmented_assignment" => node.child_by_field_name("left"),
            "named_expression" => node.child_by_field_name("name"),
            "as_pattern" | "except_clause" => node.child_by_field_name("alias"),
            "delete_statement" => node.named_child(0),
            _ => None,
        };
        if let Some(pattern) = pattern {
            Self::collect(&mut self.python_names, scope, pattern, src);
        }
    }

    fn collect(
        names: &mut HashMap<Option<usize>, HashSet<&'src str>>,
        scope: Option<usize>,
        node: Node,
        src: &'src str,
    ) {
        let mut stack = vec![node];
        while let Some(pattern) = stack.pop() {
            match pattern.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => {
                    names.entry(scope).or_default().insert(text(pattern, src));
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
                | "as_pattern_target"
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
        self.prune_sites(symbols, true);
    }

    pub(crate) fn prune_sites(self, symbols: &mut [Symbol], prune_calls: bool) {
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let visible = |name: &str, constructor: bool| {
                let mut scope = Some(index);
                loop {
                    if self
                        .names
                        .get(&scope)
                        .is_some_and(|names| names.contains(name))
                        || (constructor
                            && self
                                .python_names
                                .get(&scope)
                                .is_some_and(|names| names.contains(name) || names.contains("*")))
                    {
                        return false;
                    }
                    let Some(index) = scope else { return true };
                    scope = self.parents[index];
                }
            };
            let keep = |site: &crate::graph::Site, constructor| {
                if crate::lang::jvm::index::typed(site.inference.as_deref()) {
                    true
                } else if site.receiver.is_empty() {
                    visible(&site.name, constructor)
                } else if site.inference.as_deref() == Some("syntactic_scope") {
                    true // Rust's type/module namespace is separate from value bindings.
                } else {
                    visible(
                        site.receiver.split('.').next().unwrap_or(&site.receiver),
                        constructor,
                    )
                }
            };
            if prune_calls {
                symbol.calls.retain(|site| keep(site, false));
            }
            symbol.constructs.retain(|site| keep(site, true));
        }
    }
}

/// Binding visibility for excerpt selection. The shallow linker deliberately
/// remains more conservative and does not depend on use positions.
#[derive(Default)]
pub(crate) struct Scopes<'src> {
    bindings: Bindings<'src>,
    functions: Vec<usize>,
    lexical: HashMap<(usize, &'src str), usize>,
    directives: HashMap<(usize, &'src str), bool>,
}

impl<'src> Scopes<'src> {
    pub(crate) fn enter(&mut self, parent: Option<usize>) -> usize {
        let id = self.bindings.parents.len();
        self.bindings.enter(parent);
        self.functions.push(id);
        id
    }

    pub(crate) fn block(&mut self, parent: Option<usize>) -> usize {
        let id = self.enter(parent);
        if let Some(parent) = parent {
            self.functions[id] = self.functions[parent];
        }
        id
    }

    pub(crate) fn observe(
        &mut self,
        scope: usize,
        node: Node,
        src: &'src str,
        family: Option<Family>,
    ) {
        if matches!(family, Some(Family::JavaScript | Family::TypeScript)) {
            // Only var escapes a statement block. Assignment to an existing
            // variable never declares a local, even inside a nested closure.
            let (owner, field) = match node.kind() {
                "variable_declarator"
                    if node
                        .parent()
                        .is_some_and(|p| p.kind() == "variable_declaration") =>
                {
                    (self.functions[scope], "name")
                }
                "variable_declarator" | "class_declaration" => (scope, "name"),
                "catch_clause" => (scope, "parameter"),
                "assignment_expression" => return,
                _ => return self.bindings.observe(Some(scope), node, src),
            };
            if let Some(name) = node.child_by_field_name(field) {
                Bindings::collect(&mut self.bindings.names, Some(owner), name, src);
            }
            return;
        }
        if family == Some(Family::Python) {
            if matches!(node.kind(), "global_statement" | "nonlocal_statement") {
                for id in node
                    .named_children(&mut node.walk())
                    .filter(|c| c.kind() == "identifier")
                {
                    self.directives
                        .insert((scope, text(id, src)), node.kind() == "global_statement");
                }
                return;
            }
            self.bindings.observe_python(Some(scope), node, src);
        }
        if family == Some(Family::Rust) {
            match node.kind() {
                "let_declaration" => {
                    // The layout walk may visit siblings in reverse order.
                    // Only the earliest binding in this block matters.
                    let mut pattern = Bindings::default();
                    pattern.observe(None, node, src);
                    for name in pattern.names.into_values().flatten() {
                        let start = self.lexical.entry((scope, name)).or_insert(node.end_byte());
                        *start = (*start).min(node.end_byte());
                    }
                    return;
                }
                "assignment_expression" => return,
                _ => {}
            }
        }
        self.bindings.observe(Some(scope), node, src);
    }

    pub(crate) fn shadows(&self, scope: usize, name: &str, at: usize) -> bool {
        let mut current = Some(scope);
        while let Some(id) = current {
            let key = (id, name);
            match self.directives.get(&key) {
                Some(true) => return false, // global
                Some(false) => {}           // nonlocal: look in enclosing functions
                None => {
                    if self.lexical.get(&key).is_some_and(|&start| start <= at)
                        || [&self.bindings.names, &self.bindings.python_names]
                            .iter()
                            .any(|map| map.get(&current).is_some_and(|names| names.contains(name)))
                    {
                        return true;
                    }
                }
            }
            current = self.bindings.parents[id];
        }
        false
    }
}
