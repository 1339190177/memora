//! F# declarations and lexical references from implementation and signature trees.
use super::{Family, col, line, qualified::in_scope, semantic::TypeRelation, site, text, walk};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::collections::HashMap;
use tree_sitter::Node;

pub(super) fn extract(root: Node<'_>, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let scopes = if mode.relations() {
        Scopes::collect(root, src)
    } else {
        Scopes::default()
    };
    walk::extract_with_types(
        &walk::Spec {
            family: Family::FSharp,
            definition,
            owner,
            call: |node: Node<'_>, src: &str| call(node, src, &scopes),
            imports,
        },
        root,
        src,
        mode,
        |node, src| type_uses(node, src, &scopes),
    )
}

pub(super) fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\''))
}

fn named<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn path<'tree, 'src>(node: Node<'tree>, src: &'src str) -> Option<Vec<(Node<'tree>, &'src str)>> {
    let mut node = node;
    if node.kind() == "long_identifier_or_op" {
        node = node.named_child(0)?;
    }
    let parts = match node.kind() {
        "identifier" => vec![node],
        "long_identifier" => {
            let mut cursor = node.walk();
            let parts = node
                .named_children(&mut cursor)
                .filter(|child| !child.is_extra())
                .take(33)
                .collect::<Vec<_>>();
            if !(1..=32).contains(&parts.len()) {
                return None;
            }
            parts
        }
        _ => return None,
    };
    parts
        .into_iter()
        .map(|part| {
            let name = text(part, src);
            (part.kind() == "identifier" && identifier(name)).then_some((part, name))
        })
        .collect()
}

fn path_ref<'tree, 'src>(
    node: Node<'tree>,
    src: &'src str,
) -> Option<(Node<'tree>, &'src str, String)> {
    let mut parts = path(node, src)?;
    let (name_node, name) = parts.pop()?;
    let mut components = parts.into_iter().map(|(_, part)| part).peekable();
    let absolute = components.next_if_eq(&"global").is_some();
    let mut receiver = components.collect::<Vec<_>>().join("::");
    if absolute {
        receiver.insert_str(0, "::");
    }
    Some((name_node, name, receiver))
}

fn owner(node: Node<'_>, src: &str, current: &str) -> Option<String> {
    if node.kind() != "namespace" {
        return None;
    }
    let namespace = node.child_by_field_name("name")?;
    let name = path(namespace, src)?
        .into_iter()
        .map(|(_, name)| name)
        .collect::<Vec<_>>()
        .join("::");
    if name == "global" {
        return None;
    }
    Some(in_scope(current, &name))
}

fn module_scope(node: Node<'_>) -> Option<Node<'_>> {
    let parent = node.parent()?;
    let container = if node.kind() == "function_or_value_defn" {
        if !matches!(
            parent.kind(),
            "declaration_expression" | "value_declaration"
        ) {
            return None;
        }
        parent.parent()?
    } else {
        parent
    };
    matches!(
        container.kind(),
        "named_module" | "module_defn" | "namespace" | "file"
    )
    .then_some(container)
}

fn binding(node: Node<'_>) -> Option<(&'static str, Node<'_>)> {
    if let Some(left) = named(node, "function_declaration_left") {
        return Some(("function", named(left, "identifier")?));
    }
    let left = named(node, "value_declaration_left")?;
    let pattern = named(left, "identifier_pattern")?;
    let name = named(named(pattern, "long_identifier_or_op")?, "identifier")?;
    if pattern.named_child_count() != 1 {
        return None;
    }
    let callable = node
        .child_by_field_name("body")
        .is_some_and(|body| matches!(body.kind(), "fun_expression" | "function_expression"))
        || named(node, "curried_spec")
            .and_then(|spec| named(spec, "arguments_spec"))
            .is_some();
    Some((if callable { "function" } else { "variable" }, name))
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<walk::Def<'a>> {
    let (kind, name_node, explicit_owner) = match node.kind() {
        "named_module" => {
            let (name, _, parent) = path_ref(node.child_by_field_name("name")?, src)?;
            ("module", name, (!parent.is_empty()).then_some(parent))
        }
        "module_defn" => ("module", named(node, "identifier")?, None),
        "function_or_value_defn" | "value_definition" if module_scope(node).is_some() => {
            let (kind, name) = binding(node)?;
            (kind, name, None)
        }
        "record_field" => ("field", named(node, "identifier")?, None),
        _ if node
            .parent()
            .is_some_and(|parent| parent.kind() == "type_definition") =>
        {
            let type_name = named(node, "type_name")?.child_by_field_name("type_name")?;
            ("type", type_name, None)
        }
        _ => return None,
    };
    let name = text(name_node, src);
    identifier(name).then(|| walk::Def {
        kind,
        name_node,
        name: name.into(),
        owner: explicit_owner,
    })
}

#[derive(Default)]
struct Scopes<'src> {
    values: HashMap<usize, HashMap<&'src str, usize>>,
    first_open: HashMap<usize, usize>,
}

impl<'src> Scopes<'src> {
    fn collect(root: Node<'_>, src: &'src str) -> Self {
        let mut scopes = Self::default();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if matches!(node.kind(), "function_or_value_defn" | "value_definition")
                && let Some(scope) = module_scope(node)
                && let Some((_, name)) = binding(node)
            {
                scopes
                    .values
                    .entry(scope.id())
                    .or_default()
                    .insert(text(name, src), name.start_byte());
            }
            if node.kind() == "import_decl"
                && let Some(parent) = node.parent()
            {
                // The stack visits later siblings first.
                scopes.first_open.insert(parent.id(), node.start_byte());
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
        scopes
    }

    fn opened(&self, scope: Node<'_>, position: usize) -> bool {
        self.first_open
            .get(&scope.id())
            .is_some_and(|first| *first < position)
    }
}

fn import_item(node: Node<'_>, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    if let Some(target) = named(node, "long_identifier").and_then(|node| path(node, src)) {
        let target = target
            .into_iter()
            .map(|(_, name)| name)
            .collect::<Vec<_>>()
            .join(".");
        walk::bind_import(&mut imports, node, &target, "*", "*");
    }
    imports
}

fn imports(root: Node<'_>, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "import_decl" => imports.extend(import_item(node, src)),
            "file" | "named_module" | "module_defn" | "namespace" => {
                let mut cursor = node.walk();
                stack.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
    imports
}

fn binds(pattern: Node<'_>, name: &str, src: &str) -> bool {
    if pattern.byte_range().len() > 4096 {
        return true;
    }
    let mut stack = vec![pattern];
    let mut remaining = 256;
    while let Some(node) = stack.pop() {
        if remaining == 0 {
            return true;
        }
        remaining -= 1;
        match node.kind() {
            "identifier" => {
                if text(node, src) == name {
                    return true;
                }
            }
            // The first child is the binding pattern. The following type
            // annotation can refer to a module without shadowing that module.
            "typed_pattern" => stack.extend(node.named_child(0)),
            _ => {
                let mut cursor = node.walk();
                stack.extend(node.named_children(&mut cursor));
            }
        }
    }
    false
}

fn has_rec(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| child.kind() == "rec" && !child.is_missing())
}

fn hides_own_binding(node: Node<'_>, name: &str, src: &str) -> bool {
    let Some(module) = module_scope(node) else {
        return false;
    };
    if !binding(node).is_some_and(|(_, binding)| text(binding, src) == name) || has_rec(node) {
        return false;
    }
    // A recursive module or namespace also makes bindings in its nested modules recursive.
    !std::iter::successors(Some(module), |scope| scope.parent())
        .take(128)
        .any(|scope| {
            matches!(scope.kind(), "named_module" | "module_defn" | "namespace") && has_rec(scope)
        })
}

fn visible_call(
    node: Node<'_>,
    receiver: &str,
    name: &str,
    src: &str,
    scopes: &Scopes<'_>,
) -> bool {
    let global = receiver.starts_with("::");
    let head = if receiver.is_empty() {
        name
    } else {
        receiver.split("::").next().unwrap_or(receiver)
    };
    let mut parent = node.parent();
    for _ in 0..128 {
        let Some(scope) = parent else { return false };
        if !global {
            if scopes.opened(scope, node.start_byte()) {
                return false;
            }
            let pos = scopes
                .values
                .get(&scope.id())
                .and_then(|values| values.get(head));
            if pos.is_some_and(|pos| !receiver.is_empty() || *pos > node.start_byte()) {
                return false;
            }
            let pattern = match scope.kind() {
                "function_or_value_defn" => {
                    // The resolver would see the current definition before any outer binding.
                    if receiver.is_empty() && hides_own_binding(scope, name, src) {
                        return false;
                    }
                    named(scope, "function_declaration_left")
                        .and_then(|left| named(left, "argument_patterns"))
                }
                "fun_expression" => named(scope, "argument_patterns"),
                "rule" => scope.child_by_field_name("pattern"),
                // Nested expressions can introduce a local function or a receiver alias.
                "declaration_expression"
                    if scope.parent().is_some_and(|parent| {
                        !matches!(
                            parent.kind(),
                            "named_module" | "module_defn" | "namespace" | "file"
                        )
                    }) =>
                {
                    return false;
                }
                _ => None,
            };
            if pattern.is_some_and(|p| binds(p, head, src)) {
                return false;
            }
        }
        if scope.kind() == "file" {
            return true;
        }
        parent = scope.parent();
    }
    false
}

fn call(node: Node<'_>, src: &str, scopes: &Scopes<'_>) -> Option<Site> {
    if node.kind() != "application_expression" {
        return None;
    }
    let mut callee = node.named_child(0)?;
    for _ in 0..16 {
        match callee.kind() {
            "paren_expression" => callee = callee.named_child(0)?,
            "long_identifier_or_op" => {
                let (location, name, receiver) = path_ref(callee, src)?;
                return visible_call(node, &receiver, name, src, scopes)
                    .then(|| site(name, &receiver, line(location), col(location)))
                    .flatten();
            }
            _ => return None,
        }
    }
    None
}

fn type_relation(node: Node<'_>, receiver: &str, scopes: &Scopes<'_>) -> Option<TypeRelation> {
    let mut child = node;
    let mut relation = TypeRelation::Uses;
    let mut assigned = false;
    for _ in 0..128 {
        let parent = child.parent()?;
        if !receiver.starts_with("::") && scopes.opened(parent, node.start_byte()) {
            return None;
        }
        if !assigned {
            let inferred = match parent.kind() {
                "argument_patterns" | "argument_spec" => Some(TypeRelation::Parameter),
                "curried_spec" if named(parent, "arguments_spec").is_some() => {
                    Some(TypeRelation::Return)
                }
                "function_or_value_defn"
                    if parent.child_by_field_name("body") != Some(child)
                        && child.kind() != "function_declaration_left" =>
                {
                    Some(TypeRelation::Return)
                }
                "typed_expression" | "type_definition" | "record_field" => Some(TypeRelation::Uses),
                _ => None,
            };
            if let Some(inferred) = inferred {
                relation = inferred;
                assigned = true;
            }
        }
        if parent.kind() == "file" {
            return Some(relation);
        }
        child = parent;
    }
    None
}

fn type_uses(node: Node<'_>, src: &str, scopes: &Scopes<'_>) -> Option<(Site, TypeRelation)> {
    let target = match node.kind() {
        "simple_type" => node.named_child(0)?,
        "generic_type" | "postfix_type" => named(node, "long_identifier")?,
        _ => return None,
    };
    let (location, name, receiver) = path_ref(target, src)?;
    let relation = type_relation(node, &receiver, scopes)?;
    Some((
        site(name, &receiver, line(location), col(location))?,
        relation,
    ))
}
