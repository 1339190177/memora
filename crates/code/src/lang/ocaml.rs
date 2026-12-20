//! OCaml declarations, local module paths, and record type evidence.
use super::{Family, apostrophe_ident_ok, col, line, semantic::TypeRelation, site, text, walk};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::collections::{BTreeSet, HashMap, HashSet};
use tree_sitter::Node;

pub(super) fn extract(root: Node<'_>, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let scopes = if mode.relations() {
        Scopes::collect(root, src, mode.deep())
    } else {
        Scopes::default()
    };
    walk::extract_with_types(
        &walk::Spec {
            family: Family::Ocaml,
            definition,
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, &scopes),
            imports,
        },
        root,
        src,
        mode,
        |node, src| type_uses(node, src, &scopes),
    )
}

fn named<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<walk::Def<'a>> {
    let (kind, name_node) = match node.kind() {
        "type_binding" => ("type", node.child_by_field_name("name")?),
        "module_binding" => ("module", named(node, "module_name")?),
        "value_specification" => ("function", named(node, "value_name")?),
        "let_binding" if node.parent().and_then(value_scope).is_some() => {
            let name = node.child_by_field_name("pattern")?;
            if name.kind() != "value_name" {
                return None;
            }
            let kind = if named(node, "parameter").is_some()
                || node.child_by_field_name("body").is_some_and(|body| {
                    matches!(body.kind(), "fun_expression" | "function_expression")
                }) {
                "function"
            } else {
                "variable"
            };
            (kind, name)
        }
        "field_declaration" => ("field", named(node, "field_name")?),
        _ => return None,
    };
    let name = text(name_node, src);
    apostrophe_ident_ok(name).then(|| walk::Def {
        kind,
        name_node,
        name: name.into(),
        owner: None,
    })
}

fn value_scope(definition: Node<'_>) -> Option<Node<'_>> {
    definition
        .parent()
        .filter(|parent| matches!(parent.kind(), "structure" | "compilation_unit"))
}

fn imports(root: Node<'_>, src: &str) -> Vec<Import> {
    let mut cursor = root.walk();
    let mut imports = Vec::new();
    for declaration in root
        .named_children(&mut cursor)
        .filter(|node| node.kind() == "open_module")
    {
        if let Some(path) = named(declaration, "module_path") {
            let module = text(path, src);
            if module.split('.').all(apostrophe_ident_ok) {
                walk::bind_import(&mut imports, declaration, module, "*", "*");
            }
        }
    }
    imports
}

fn identifier_path<'a>(
    node: Node<'a>,
    name_kind: &str,
    src: &'a str,
) -> Option<(Node<'a>, String)> {
    let name = named(node, name_kind)?;
    let rest = src.get(node.start_byte()..name.start_byte())?.trim_end();
    if !apostrophe_ident_ok(text(name, src)) {
        return None;
    }
    if rest.is_empty() {
        return Some((name, String::new()));
    }
    let prefix = rest.strip_suffix('.')?.trim_end();
    prefix
        .split('.')
        .map(str::trim)
        .all(apostrophe_ident_ok)
        .then(|| {
            (
                name,
                prefix
                    .split('.')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join("::"),
            )
        })
}

fn call(node: Node<'_>, src: &str, scopes: &Scopes<'_, '_>) -> Option<Site> {
    if node.kind() != "application_expression" {
        return None;
    }
    let callee = node
        .child_by_field_name("function")
        .filter(|node| node.kind() == "value_path")?;
    let (name, module) = identifier_path(callee, "value_name", src)?;
    let ident = text(name, src);
    if !visible(node, ident, module.is_empty(), src, scopes) {
        return None;
    }
    site(ident, &module, line(name), col(name))
}

fn visible(
    node: Node<'_>,
    name: &str,
    unqualified: bool,
    src: &str,
    scopes: &Scopes<'_, '_>,
) -> bool {
    let mut check_binding_scope = unqualified;
    let mut parent = node.parent();
    for _ in 0..128 {
        let Some(scope) = parent else { return false };
        if scopes.opens.contains(&scope.id()) {
            return false;
        }
        // The graph lookup stops at the nearest scope with this name.
        // A declaration that is still out of scope makes its result unsafe.
        if check_binding_scope
            && let Some(visible_at) = scopes
                .value_visibility
                .get(&scope.id())
                .and_then(|values| values.get(name))
        {
            if *visible_at > node.start_byte() {
                return false;
            }
            check_binding_scope = false;
        }
        match scope.kind() {
            "let_binding" | "fun_expression" | "match_case" if unqualified => {
                if scope.child_by_field_name("pattern").is_some_and(|pattern| {
                    scope.kind() == "match_case" && binds(pattern, name, src)
                }) {
                    return false;
                }
                let mut cursor = scope.walk();
                if scope
                    .named_children(&mut cursor)
                    .any(|parameter| parameter.kind() == "parameter" && binds(parameter, name, src))
                {
                    return false;
                }
            }
            "let_expression" | "local_open_expression" => return false,
            "compilation_unit" => return true,
            _ => {}
        }
        parent = scope.parent();
    }
    false
}

fn binds(pattern: Node<'_>, name: &str, src: &str) -> bool {
    let raw = text(pattern, src);
    raw.len() > 4096
        || raw
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '\''))
            .any(|word| word == name)
}

#[derive(Default)]
struct Scopes<'tree, 'src> {
    types: HashMap<usize, Types<'tree, 'src>>,
    opens: HashSet<usize>,
    value_visibility: HashMap<usize, HashMap<&'src str, usize>>,
}

#[derive(Default)]
struct Types<'tree, 'src> {
    names: HashSet<&'src str>,
    records: HashMap<BTreeSet<&'src str>, Vec<Node<'tree>>>,
}

impl<'tree, 'src> Scopes<'tree, 'src> {
    fn collect(root: Node<'tree>, src: &'src str, with_types: bool) -> Self {
        let mut scopes = Self::default();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "value_definition" => {
                    if let Some(scope) = value_scope(node) {
                        let mut cursor = node.walk();
                        let recursive = node
                            .children(&mut cursor)
                            .take_while(|child| child.kind() != "let_binding")
                            .any(|child| child.kind() == "rec");
                        // A recursive group introduces its names before its
                        // right-hand sides. A nonrecursive group introduces
                        // its names only after the entire group.
                        let visible_at = if recursive {
                            node.start_byte()
                        } else {
                            node.end_byte()
                        };
                        let values = scopes.value_visibility.entry(scope.id()).or_default();
                        let mut cursor = node.walk();
                        for binding in node
                            .named_children(&mut cursor)
                            .filter(|child| child.kind() == "let_binding")
                        {
                            if let Some(pattern) = binding
                                .child_by_field_name("pattern")
                                .filter(|pattern| pattern.kind() == "value_name")
                            {
                                // Traversal visits later declarations first.
                                values.insert(text(pattern, src), visible_at);
                            }
                        }
                    }
                }
                "type_binding" if with_types => {
                    if let Some(name) = node.child_by_field_name("name")
                        && let Some(scope) =
                            node.parent().and_then(|definition| definition.parent())
                    {
                        let types = scopes.types.entry(scope.id()).or_default();
                        types.names.insert(text(name, src));
                        if let Some(body) = node
                            .child_by_field_name("body")
                            .filter(|body| body.kind() == "record_declaration")
                        {
                            let mut cursor = body.walk();
                            let fields = body
                                .named_children(&mut cursor)
                                .filter(|field| field.kind() == "field_declaration")
                                .filter_map(|field| {
                                    named(field, "field_name").map(|name| text(name, src))
                                })
                                .take(129)
                                .collect::<BTreeSet<_>>();
                            if fields.len() <= 128 {
                                types.records.entry(fields).or_default().push(name);
                            }
                        }
                    }
                }
                "open_module" | "include_module" => {
                    if let Some(scope) = node.parent() {
                        scopes.opens.insert(scope.id());
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
        for types in scopes.types.values_mut() {
            for declarations in types.records.values_mut() {
                declarations.reverse();
            }
        }
        scopes
    }

    fn literal_type(&self, literal: Node<'_>, src: &'src str) -> Option<Node<'tree>> {
        // A complete unqualified literal supplies type evidence when exactly
        // one visible declaration has the same labels.
        let mut fields = BTreeSet::new();
        let mut cursor = literal.walk();
        for field in literal
            .named_children(&mut cursor)
            .filter(|node| !node.is_extra())
        {
            let path = named(field, "field_path")?;
            let (name, module) = identifier_path(path, "field_name", src)?;
            if !module.is_empty() || !fields.insert(text(name, src)) || fields.len() > 128 {
                return None;
            }
        }
        if fields.is_empty() {
            return None;
        }
        let mut result = None;
        let mut inner = Vec::new();
        let mut scope = literal.parent();
        for _ in 0..128 {
            let Some(parent) = scope else { return result };
            if self.opens.contains(&parent.id()) || parent.kind() == "local_open_expression" {
                return None;
            }
            if let Some(types) = self.types.get(&parent.id()) {
                // Declarations were visited in source order.
                let preceding = types
                    .records
                    .get(&fields)
                    .into_iter()
                    .flatten()
                    .take(2)
                    .take_while(|record| record.start_byte() < literal.start_byte());
                for name in preceding {
                    if result.is_some()
                        || inner
                            .iter()
                            .any(|scope: &&Types<'_, '_>| scope.names.contains(text(*name, src)))
                    {
                        return None;
                    }
                    result = Some(*name);
                }
                inner.push(types);
            }
            scope = parent.parent();
        }
        None
    }
}

fn type_uses(node: Node<'_>, src: &str, scopes: &Scopes<'_, '_>) -> Vec<(Site, TypeRelation)> {
    let reference = match node.kind() {
        "type_constructor_path" => {
            identifier_path(node, "type_constructor", src).map(|(name, module)| {
                let mut parent = node.parent();
                let mut relation = TypeRelation::Uses;
                for _ in 0..40 {
                    let Some(scope) = parent else { break };
                    match scope.kind() {
                        "parameter" => {
                            relation = TypeRelation::Parameter;
                            break;
                        }
                        "let_binding" | "field_declaration" | "type_binding"
                        | "typed_expression" => break,
                        _ => parent = scope.parent(),
                    }
                }
                (name, module, relation)
            })
        }
        "record_expression" => scopes
            .literal_type(node, src)
            .map(|name| (name, String::new(), TypeRelation::Uses)),
        _ => None,
    };
    let Some((name, module, relation)) = reference else {
        return Vec::new();
    };
    let location = if node.kind() == "record_expression" {
        node
    } else {
        name
    };
    site(text(name, src), &module, line(location), col(location))
        .map(|site| (site, relation))
        .into_iter()
        .collect()
}
