//! PHP namespace scopes and call sites with statically identifiable targets.
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use std::collections::{BTreeMap, HashMap};
use tree_sitter::Node;

pub fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let env = Environment::collect(root, src);
    let (symbols, _) = walk::extract(
        &Spec {
            family: Family::Php,
            definition,
            owner: |node: Node, _: &str, current: &str| {
                let namespace = &env.at(node).name;
                (current.is_empty() && !namespace.is_empty()).then(|| namespace.clone())
            },
            call: |node: Node, src: &str| call(node, src, env.at(node)),
            imports: |_, _| Vec::new(),
        },
        root,
        src,
        mode,
    );
    (
        symbols,
        if mode.relations() {
            env.imports
        } else {
            Vec::new()
        },
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_declaration" | "trait_declaration" => "type",
        "interface_declaration" => "interface",
        "enum_declaration" => "enum",
        "method_declaration" if class_owner(node, src).is_some() => "function",
        "function_definition" => "function",
        "property_element" if class_owner(node, src).is_some() => "field",
        _ => return None,
    };
    let id = node.child_by_field_name("name")?;
    let name = text(id, src)
        .strip_prefix('$')
        .unwrap_or_else(|| text(id, src));
    ident_ok(name).then(|| Def {
        kind,
        name_node: id,
        name: name.to_owned(),
        owner: None,
    })
}

#[derive(Default)]
struct Namespace {
    name: String,
    types: HashMap<String, String>,
    functions: HashMap<String, String>,
}

impl Namespace {
    fn resolve(&self, spelling: &str, is_function: bool) -> Option<String> {
        if let Some(absolute) = spelling.strip_prefix('\\') {
            return normalize(absolute);
        }
        if spelling
            .get(..10)
            .is_some_and(|head| head.eq_ignore_ascii_case("namespace\\"))
        {
            return Some(in_namespace(&self.name, &normalize(&spelling[10..])?));
        }
        let name = normalize(spelling)?;
        let (first, rest) = name.split_once('\\').unwrap_or((&name, ""));
        let aliases = if is_function && rest.is_empty() {
            &self.functions
        } else {
            &self.types
        };
        Some(match aliases.get(&first.to_ascii_lowercase()) {
            Some(target) if target.is_empty() => return None,
            Some(target) => {
                if rest.is_empty() {
                    target.clone()
                } else {
                    in_namespace(target, rest)
                }
            }
            None => in_namespace(&self.name, &name),
        })
    }
}

struct Environment {
    scopes: BTreeMap<usize, Namespace>,
    imports: Vec<Import>,
}

impl Environment {
    fn collect(root: Node, src: &str) -> Self {
        let mut env = Self {
            scopes: BTreeMap::from([(0, Namespace::default())]),
            imports: Vec::new(),
        };
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            if node.kind() == "namespace_definition" {
                let name = field(node, "name", src)
                    .and_then(normalize)
                    .unwrap_or_default();
                let mut scope = Namespace {
                    name,
                    ..Namespace::default()
                };
                if let Some(body) = node.child_by_field_name("body") {
                    let mut cursor = body.walk();
                    for child in body.named_children(&mut cursor) {
                        if child.kind() == "namespace_use_declaration" {
                            add_imports(child, src, &mut scope, &mut env.imports);
                        }
                    }
                    env.scopes.insert(node.end_byte(), Namespace::default());
                }
                env.scopes.insert(node.start_byte(), scope);
            } else if node.kind() == "namespace_use_declaration" {
                let mut scope = env.scopes.last_entry().expect("root scope");
                add_imports(node, src, scope.get_mut(), &mut env.imports);
            }
        }
        env
    }

    fn at(&self, node: Node) -> &Namespace {
        self.scopes
            .range(..=node.start_byte())
            .next_back()
            .expect("root scope")
            .1
    }
}

fn add_imports(node: Node, src: &str, scope: &mut Namespace, imports: &mut Vec<Import>) {
    let group = node.child_by_field_name("body");
    let prefix = if group.is_some() {
        node.named_children(&mut node.walk())
            .find(|child| child.kind() == "namespace_name")
            .and_then(|name| normalize(text(name, src).trim_start_matches('\\')))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let list = group.unwrap_or(node);
    let mut cursor = list.walk();
    for clause in list
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "namespace_use_clause")
    {
        let Some(name) = clause
            .named_child(0)
            .and_then(|name| normalize(text(name, src).trim_start_matches('\\')))
        else {
            continue;
        };
        let target = in_namespace(&prefix, &name);
        let basename = name.rsplit('\\').next().expect("name");
        let alias = field(clause, "alias", src).unwrap_or(basename);
        let kind = field(clause, "type", src).or_else(|| field(node, "type", src));
        let bindings = match kind {
            Some("function") => Some(&mut scope.functions),
            Some("const") => None,
            _ => Some(&mut scope.types),
        };
        if let Some(bindings) = bindings {
            // Ambiguous aliases leave the reference unresolved.
            bindings
                .entry(alias.to_ascii_lowercase())
                .and_modify(|existing| existing.clear())
                .or_insert_with(|| target.clone());
        }
        walk::bind_import(imports, clause, &target, basename, alias);
    }
}

fn normalize(spelling: &str) -> Option<String> {
    let segments = spelling.split('\\').map(str::trim);
    if spelling.len() > 512 || !segments.clone().all(ident_ok) {
        return None;
    }
    Some(segments.collect::<Vec<_>>().join("\\"))
}

fn in_namespace(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}\\{name}")
    }
}

fn class_owner<'a>(mut node: Node<'a>, src: &'a str) -> Option<&'a str> {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                return field(parent, "name", src);
            }
            "anonymous_class" | "function_definition" => return None,
            _ => {}
        }
        node = parent;
    }
    None
}

fn class_ref(node: Node, src: &str, scope: &Namespace) -> Option<String> {
    let spelling = text(node, src);
    match node.kind() {
        "name" | "relative_scope" if spelling.eq_ignore_ascii_case("self") => {
            Some(in_namespace(&scope.name, class_owner(node, src)?))
        }
        "name"
            if ["static", "parent"]
                .iter()
                .any(|keyword| spelling.eq_ignore_ascii_case(keyword)) =>
        {
            None
        }
        "name" | "qualified_name" | "relative_name" => scope.resolve(spelling, false),
        "named_type" | "optional_type" => class_ref(node.named_child(0)?, src, scope),
        _ => None,
    }
    .filter(|name| !name.is_empty())
}

fn constructed_type(node: Node, src: &str, scope: &Namespace) -> Option<String> {
    class_ref(node.named_child(0)?, src, scope)
}

fn target_site(target: &str, node: Node, bare_namespace_call: bool) -> Option<Site> {
    let (receiver, name) = match target.rsplit_once('\\') {
        Some((namespace, name)) if bare_namespace_call => (format!("{namespace}\\?"), name),
        Some((namespace, name)) => (format!("{namespace}\\"), name),
        None => (String::new(), target),
    };
    site(name, &receiver, line(node), col(node))
}

fn call(node: Node, src: &str, scope: &Namespace) -> Option<Site> {
    match node.kind() {
        "object_creation_expression" => {
            target_site(&constructed_type(node, src, scope)?, node, false)
        }
        "function_call_expression" => {
            let name = node.child_by_field_name("function")?;
            if !matches!(name.kind(), "name" | "qualified_name" | "relative_name") {
                return None;
            }
            let spelling = text(name, src);
            let bare = name.kind() == "name"
                && !scope.functions.contains_key(&spelling.to_ascii_lowercase());
            target_site(&scope.resolve(spelling, true)?, name, bare)
        }
        "scoped_call_expression" | "member_call_expression" | "nullsafe_member_call_expression" => {
            let name = node
                .child_by_field_name("name")
                .filter(|name| name.kind() == "name")?;
            let receiver = if let Some(class) = node.child_by_field_name("scope") {
                class_ref(class, src, scope)
            } else {
                let object = node.child_by_field_name("object")?;
                receiver_type(object, src, scope)
            };
            site(
                text(name, src),
                receiver.as_deref().unwrap_or("*"),
                line(name),
                col(name),
            )
        }
        _ => None,
    }
}

fn receiver_type(mut node: Node, src: &str, scope: &Namespace) -> Option<String> {
    for _ in 0..16 {
        match node.kind() {
            "parenthesized_expression" => node = node.named_child(0)?,
            "object_creation_expression" => return constructed_type(node, src, scope),
            "variable_name" if text(node, src) == "$this" => {
                return Some(in_namespace(&scope.name, class_owner(node, src)?));
            }
            "variable_name" => return local_type(node, src, scope),
            _ => return None,
        }
    }
    None
}

fn local_type(receiver: Node, src: &str, scope: &Namespace) -> Option<String> {
    let name = text(receiver, src);
    let mut statement = receiver;
    let body = loop {
        let parent = statement.parent()?;
        if matches!(
            parent.kind(),
            "function_definition" | "method_declaration" | "anonymous_function" | "arrow_function"
        ) {
            return None;
        }
        if parent.kind() == "compound_statement" {
            break parent;
        }
        statement = parent;
    };
    let function = body.parent()?;
    if !matches!(
        function.kind(),
        "function_definition" | "method_declaration"
    ) || function.child_by_field_name("body") != Some(body)
        || src[statement.start_byte()..receiver.start_byte()].contains(name)
    {
        return None;
    }
    let mut budget = 1024;
    let mut previous = statement.prev_named_sibling();
    let mut binding = None;
    while let Some(prior) = previous {
        let assignment = prior.named_child(0).filter(|node| {
            prior.kind() == "expression_statement" && node.kind() == "assignment_expression"
        });
        if let Some(assignment) = assignment
            && assignment
                .child_by_field_name("left")
                .is_some_and(|node| node.kind() == "variable_name" && text(node, src) == name)
        {
            if binding.is_some() {
                return None;
            }
            let value = assignment.child_by_field_name("right")?;
            if value.kind() != "object_creation_expression"
                || touches_binding(value, name, src, &mut budget)
            {
                return None;
            }
            binding = Some(constructed_type(value, src, scope)?);
        } else if touches_binding(prior, name, src, &mut budget) {
            return None;
        }
        previous = prior.prev_named_sibling();
    }
    if let Some(binding) = binding {
        return Some(binding);
    }
    let params = function.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    let parameter = params.named_children(&mut cursor).find(|node| {
        node.kind() == "simple_parameter"
            && field(*node, "name", src) == Some(name)
            && node.child_by_field_name("reference_modifier").is_none()
    })?;
    class_ref(parameter.child_by_field_name("type")?, src, scope)
}

fn touches_binding(root: Node, name: &str, src: &str, budget: &mut usize) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let Some(next) = budget.checked_sub(1) else {
            return true;
        };
        *budget = next;
        match node.kind() {
            "variable_name" if text(node, src) == name => return true,
            "dynamic_variable_name"
            | "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression"
            | "goto_statement"
            | "named_label_statement"
            | "ERROR" => return true,
            "function_call_expression"
                if field(node, "function", src).is_some_and(|name| {
                    matches!(
                        name.to_ascii_lowercase().as_str(),
                        "eval" | "extract" | "parse_str"
                    )
                }) =>
            {
                return true;
            }
            _ => {}
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    false
}
