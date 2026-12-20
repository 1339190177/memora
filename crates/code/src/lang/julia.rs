//! Julia declarations and conservative same-file resolution.
use super::qualified::in_scope;
use super::semantic::TypeRelation;
use super::walk::{self, Def, Spec};
use super::{Family, col, ident_ok, line, site, text};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::collections::HashMap;
use tree_sitter::Node;

pub(super) const CONSTRUCTOR: &str = "julia_constructor";
const METHOD: &str = "julia_method:";

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let scopes = mode.relations().then(|| Scopes::collect(root, src));
    walk::extract_with_types(
        &Spec {
            family: Family::Julia,
            definition,
            owner: |_: Node<'_>, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, scopes.as_ref()?),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
        |node, src| {
            scopes
                .as_ref()
                .map_or_else(Vec::new, |scopes| type_uses(node, src, scopes))
        },
    )
}

fn children(node: Node<'_>) -> impl DoubleEndedIterator<Item = Node<'_>> {
    (0..node.named_child_count())
        .filter_map(move |index| node.named_child(index).filter(|child| !child.is_extra()))
}

fn header(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "function_definition" => children(children(node).next()?).next(),
        "assignment" => children(node).next(),
        _ => None,
    }
}

fn head(node: Node<'_>) -> Option<Node<'_>> {
    let mut node = header(node)?;
    while matches!(node.kind(), "where_expression" | "typed_expression") {
        node = children(node).next()?;
    }
    (node.kind() == "call_expression").then_some(node)
}

fn call_parts(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let mut children = children(node);
    let target = children.next()?;
    let arguments = children.next()?;
    (arguments.kind() == "argument_list").then_some((target, arguments))
}

fn type_name(mut node: Node<'_>) -> Option<Node<'_>> {
    while matches!(
        node.kind(),
        "type_head" | "binary_expression" | "parametrized_type_expression"
    ) {
        node = children(node).next()?;
    }
    matches!(node.kind(), "identifier" | "field_expression").then_some(node)
}

fn quoted(node: Node<'_>) -> bool {
    let mut parent = node.parent();
    while let Some(node) = parent {
        if matches!(node.kind(), "quote_statement" | "quote_expression") {
            return true;
        }
        parent = node.parent();
    }
    false
}

pub(super) fn identifier(name: &str) -> bool {
    // A trailing ! is part of a Julia mutating function's identifier.
    name.len() <= 180 && ident_ok(name.trim_end_matches('!'))
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let (kind, name_node) = match node.kind() {
        "module_definition" => ("module", node.child_by_field_name("name")?),
        "struct_definition" | "abstract_definition" | "primitive_definition" => {
            ("type", type_name(children(node).next()?)?)
        }
        "function_definition" | "assignment" => ("function", call_parts(head(node)?)?.0),
        "typed_expression" if node.parent()?.kind() == "struct_definition" => {
            ("field", children(node).next()?)
        }
        "identifier" if node.parent()?.kind() == "struct_definition" => ("field", node),
        _ => return None,
    };
    let name = text(name_node, src);
    (name_node.kind() == "identifier" && identifier(name) && !quoted(node)).then(|| Def {
        kind,
        name_node,
        name: name.to_owned(),
        owner: None,
    })
}

fn annotation(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "typed_expression" => children(node).nth(1),
        "unary_typed_expression" => children(node).next(),
        "named_argument" | "splat_expression" => annotation(children(node).next()?),
        _ => None,
    }
}

pub(super) fn method_name(node: Node<'_>, src: &str, name: &str) -> String {
    let Some((_, params)) = head(node).and_then(call_parts) else {
        return name.to_owned();
    };
    let mut parts = Vec::new();
    for param in children(params) {
        let ty = annotation(param).map_or("Any", |node| text(node, src));
        let mut part: String = ty.chars().filter(|ch| !ch.is_whitespace()).collect();
        // Keep namespace separators reserved for lexical containment.
        part = part.replace(':', "%3A");
        if param.kind() == "splat_expression" {
            part.push_str("...");
        }
        parts.push(part);
    }
    let dispatch = parts.join(",");
    if dispatch.len() > 160 {
        format!("{name}({})", blake3::hash(dispatch.as_bytes()).to_hex())
    } else {
        format!("{name}({dispatch})")
    }
}

pub(super) fn method_key(inference: &str) -> Option<&str> {
    inference.strip_prefix(METHOD)
}

pub(crate) fn structural_owner<'a>(qualified: &'a str, name: &str) -> Option<&'a str> {
    let (owner, method) = qualified.rsplit_once("::")?;
    let (method, _) = method.split_once('(')?;
    (method == name).then_some(owner)
}

#[derive(Clone, Copy)]
struct Arity {
    required: usize,
    maximum: Option<usize>,
    known: bool,
}

struct Method {
    arity: Arity,
    key: String,
}

enum Vararg {
    Fixed(usize),
    Unbounded,
    Unknown,
}

fn vararg(parameter: Node<'_>, src: &str) -> Option<Vararg> {
    if parameter.kind() == "splat_expression" {
        return Some(Vararg::Unbounded);
    }
    let ty = annotation(parameter)?;
    if !matches!(
        text(type_name(ty)?, src),
        "Vararg" | "Core.Vararg" | "Base.Vararg"
    ) {
        return None;
    }
    let Some(arguments) = children(ty).nth(1) else {
        return Some(Vararg::Unbounded);
    };
    let Some(count) = children(arguments).nth(1) else {
        return Some(Vararg::Unbounded);
    };
    Some(
        text(count, src)
            .parse()
            .map_or(Vararg::Unknown, Vararg::Fixed),
    )
}

fn positional_args(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    (0..node.child_count())
        .filter_map(move |index| node.child(index))
        .take_while(|child| child.kind() != ";")
        .filter(|child| child.is_named() && !child.is_extra())
}

impl Arity {
    fn declaration(arguments: Node<'_>, src: &str) -> Self {
        let mut required = 0usize;
        let mut maximum = Some(0usize);
        let mut known = true;
        for parameter in positional_args(arguments) {
            match vararg(parameter, src) {
                Some(Vararg::Fixed(count)) => {
                    required = required.saturating_add(count);
                    maximum = maximum.map(|max| max.saturating_add(count));
                }
                Some(Vararg::Unbounded) => maximum = None,
                Some(Vararg::Unknown) => {
                    maximum = None;
                    known = false;
                }
                None => {
                    required =
                        required.saturating_add(usize::from(parameter.kind() != "named_argument"));
                    maximum = maximum.map(|max| max.saturating_add(1));
                }
            }
        }
        Self {
            required,
            maximum,
            known,
        }
    }

    fn accepts(self, count: usize) -> bool {
        count >= self.required && self.maximum.is_none_or(|maximum| count <= maximum)
    }
}

enum Binding {
    Function(Vec<Method>),
    Type { constructible: bool },
    Module { declaration: usize },
    Value,
}

struct Namespace {
    qualified: String,
    module: bool,
    bindings: HashMap<String, Binding>,
}

#[derive(Default)]
struct Scopes {
    namespaces: HashMap<usize, Namespace>,
}

impl Scopes {
    fn collect(root: Node<'_>, src: &str) -> Self {
        let mut index = Self::default();
        index.namespaces.insert(
            root.id(),
            Namespace {
                qualified: String::new(),
                module: true,
                bindings: HashMap::new(),
            },
        );
        let mut stack = vec![(root, root.id())];
        while let Some((node, mut scope)) = stack.pop() {
            if matches!(node.kind(), "quote_statement" | "quote_expression") {
                continue;
            }
            if let Some(bindings) = anonymous_bindings(node, src) {
                let qualified = index.namespaces[&scope].qualified.clone();
                scope = node.id();
                index.namespaces.insert(
                    scope,
                    Namespace {
                        qualified,
                        module: false,
                        bindings,
                    },
                );
            }
            if let Some(def) = definition(node, src) {
                let key = if def.kind == "function" {
                    method_name(node, src, &def.name)
                } else {
                    def.name.clone()
                };
                let scope_binding = match def.kind {
                    "module" => Some(Binding::Module {
                        declaration: node.id(),
                    }),
                    "function" => head(node).and_then(call_parts).map(|(_, args)| {
                        Binding::Function(vec![Method {
                            arity: Arity::declaration(args, src),
                            key: key.clone(),
                        }])
                    }),
                    "type" => Some(Binding::Type {
                        constructible: node.kind() == "struct_definition",
                    }),
                    _ => None,
                };
                if let Some(binding) = scope_binding {
                    let namespace = index.namespaces.get_mut(&scope).unwrap();
                    let qualified = in_scope(&namespace.qualified, &key);
                    insert(&mut namespace.bindings, def.name.clone(), binding);
                    let mut bindings = HashMap::new();
                    if def.kind == "module" {
                        bindings.insert(
                            def.name,
                            Binding::Module {
                                declaration: node.id(),
                            },
                        );
                    } else if let Some((_, args)) = head(node).and_then(call_parts) {
                        for parameter in children(args) {
                            bind_values(parameter, src, &mut bindings);
                        }
                    }
                    scope = node.id();
                    index.namespaces.insert(
                        scope,
                        Namespace {
                            qualified,
                            module: def.kind == "module",
                            bindings,
                        },
                    );
                }
            } else if matches!(node.kind(), "assignment" | "compound_assignment_expression")
                && let Some(lhs) = children(node).next()
            {
                bind_values(
                    lhs,
                    src,
                    &mut index.namespaces.get_mut(&scope).unwrap().bindings,
                );
            }
            stack.extend(children(node).rev().map(|child| (child, scope)));
        }
        index
    }

    fn bare(&self, mut node: Node<'_>, name: &str) -> Option<(&Namespace, &Binding)> {
        while let Some(parent) = node.parent() {
            if let Some(namespace) = self.namespaces.get(&parent.id()) {
                if let Some(binding) = namespace.bindings.get(name) {
                    return Some((namespace, binding));
                }
                // Nested Julia modules have their own global namespaces.
                if namespace.module {
                    return None;
                }
            }
            node = parent;
        }
        None
    }

    fn binding(&self, at: Node<'_>, target: Node<'_>, src: &str) -> Option<(&Namespace, &Binding)> {
        match target.kind() {
            "identifier" => self.bare(at, text(target, src)),
            "field_expression" => {
                let receiver = target.child_by_field_name("value")?;
                let name = children(target).last()?;
                let (_, Binding::Module { declaration }) = self.binding(at, receiver, src)? else {
                    return None;
                };
                let namespace = self.namespaces.get(declaration)?;
                Some((namespace, namespace.bindings.get(text(name, src))?))
            }
            _ => None,
        }
    }
}

fn insert(bindings: &mut HashMap<String, Binding>, name: String, binding: Binding) {
    use std::collections::hash_map::Entry;
    match bindings.entry(name) {
        Entry::Vacant(slot) => {
            slot.insert(binding);
        }
        Entry::Occupied(mut slot) => match (slot.get_mut(), binding) {
            (Binding::Function(methods), Binding::Function(more)) => methods.extend(more),
            // Julia permits methods on a declared struct as outer constructors.
            (
                Binding::Type {
                    constructible: true,
                },
                Binding::Function(_),
            ) => {}
            _ => {
                slot.insert(Binding::Value);
            }
        },
    }
}

fn anonymous_bindings(node: Node<'_>, src: &str) -> Option<HashMap<String, Binding>> {
    let mut bindings = HashMap::new();
    match node.kind() {
        "let_statement" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor).skip(1) {
                if matches!(child.kind(), ";" | "\\n") || child.kind() == "end" {
                    break;
                }
                match child.kind() {
                    "identifier" => bind_values(child, src, &mut bindings),
                    "let_binding" => {
                        if let Some(lhs) = children(child).next() {
                            bind_values(lhs, src, &mut bindings);
                        }
                    }
                    _ => {}
                }
            }
        }
        "for_statement" => {
            for binding in children(node).take_while(|node| node.kind() == "for_binding") {
                if let Some(lhs) = children(binding).next() {
                    bind_values(lhs, src, &mut bindings);
                }
            }
        }
        "arrow_function_expression" | "do_clause" => {
            let parameters = children(node).next()?;
            if parameters.kind() == "argument_list" {
                for parameter in children(parameters) {
                    bind_values(parameter, src, &mut bindings);
                }
            } else {
                bind_values(parameters, src, &mut bindings);
            }
        }
        _ => return None,
    }
    Some(bindings)
}

fn bind_values(node: Node<'_>, src: &str, bindings: &mut HashMap<String, Binding>) {
    match node.kind() {
        "identifier" => insert(bindings, text(node, src).to_owned(), Binding::Value),
        "typed_expression" | "named_argument" | "splat_expression" => {
            if let Some(first) = children(node).next() {
                bind_values(first, src, bindings);
            }
        }
        "tuple_expression" | "open_tuple" | "parenthesized_expression" => {
            for child in children(node) {
                bind_values(child, src, bindings);
            }
        }
        _ => {}
    }
}

fn reference(target: Node<'_>, src: &str, namespace: &Namespace) -> Option<Site> {
    let name = if target.kind() == "field_expression" {
        children(target).last()?
    } else {
        target
    };
    site(text(name, src), &namespace.qualified, line(name), col(name))
}

fn call(node: Node<'_>, src: &str, scopes: &Scopes) -> Option<Site> {
    if node.kind() != "call_expression" || quoted(node) {
        return None;
    }
    let mut child = node;
    while let Some(parent) = child.parent() {
        if parent.kind() == "signature"
            || (parent.kind() == "assignment"
                && head(parent).is_some()
                && children(parent).next() == Some(child))
        {
            return None;
        }
        child = parent;
    }
    let (mut target, arguments) = call_parts(node)?;
    if target.kind() == "parametrized_type_expression" {
        target = type_name(target)?;
    }
    let (namespace, binding) = scopes.binding(node, target, src)?;
    let mut site = reference(target, src, namespace)?;
    match binding {
        Binding::Function(methods) => {
            let mut count = usize::from(children(node).any(|child| child.kind() == "do_clause"));
            for argument in positional_args(arguments) {
                match argument.kind() {
                    "splat_expression" | "for_clause" => return None,
                    "named_argument" => continue,
                    _ => count += 1,
                }
            }
            let mut candidates = methods.iter().filter(|method| method.arity.accepts(count));
            let candidate = candidates.next()?;
            if candidate.arity.known && candidates.next().is_none() {
                site.inference = Some(format!("{METHOD}{}", candidate.key));
            }
        }
        Binding::Type {
            constructible: true,
        } => site.inference = Some(CONSTRUCTOR.into()),
        _ => return None,
    }
    Some(site)
}

fn type_uses(node: Node<'_>, src: &str, scopes: &Scopes) -> Vec<(Site, TypeRelation)> {
    let mut sites = Vec::new();
    let mut emit = |ty, relation| {
        if let Some(target) = type_name(ty)
            && let Some((namespace, Binding::Type { .. })) = scopes.binding(target, target, src)
            && let Some(site) = reference(target, src, namespace)
        {
            sites.push((site, relation));
        }
    };
    if let Some((_, arguments)) = head(node).and_then(call_parts) {
        for ty in children(arguments).filter_map(annotation) {
            emit(ty, TypeRelation::Parameter);
        }
        let mut header = header(node);
        while header.is_some_and(|node| node.kind() == "where_expression") {
            header = header.and_then(|node| children(node).next());
        }
        if let Some(ty) = header.and_then(annotation) {
            emit(ty, TypeRelation::Return);
        }
    } else if node.kind() == "typed_expression"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "struct_definition")
        && let Some(ty) = annotation(node)
    {
        emit(ty, TypeRelation::Uses);
    }
    sites
}
