//! Scala declarations, package scopes, and calls with identifiable receivers.
use super::qualified::{in_scope, lookup_lexical};
use super::walk::{self, Def, Spec};
use super::{Family, col, field, ident_ok, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol};
use tree_sitter::Node;

const SINGLETON_RECEIVER: &str = "@object:";
const IMPORTED_MEMBER: &str = "@member:";

pub(super) fn extract(root: Node, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    walk::extract(
        &Spec {
            family: Family::Scala,
            definition,
            owner,
            call,
            imports,
        },
        root,
        src,
        mode,
    )
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<Def<'a>> {
    let kind = match node.kind() {
        "class_definition" => "type",
        "object_definition" => "object",
        "trait_definition" => "interface",
        "enum_definition" => "enum",
        "function_definition" | "function_declaration" => "function",
        "type_definition" => "alias",
        "class_parameter"
            if node
                .children(&mut node.walk())
                .any(|child| matches!(child.kind(), "val" | "var")) =>
        {
            "field"
        }
        "val_definition" | "var_definition" => match node.parent()?.kind() {
            "template_body" | "enum_body"
                if node.parent()?.parent()?.kind() != "package_clause" =>
            {
                "field"
            }
            "compilation_unit" | "template_body" => "variable",
            _ => return None,
        },
        _ => return None,
    };
    let name_node = if matches!(node.kind(), "val_definition" | "var_definition") {
        node.child_by_field_name("pattern")?
    } else {
        node.child_by_field_name("name")?
    };
    let name = identifier(name_node, src)?;
    Some(Def {
        kind,
        name_node,
        name: name.into(),
        owner: None,
    })
}

fn identifier<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    if !matches!(node.kind(), "identifier" | "type_identifier") {
        return None;
    }
    let raw = text(node, src);
    let name = raw
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(raw);
    ident_ok(name).then_some(name)
}

fn package_name(node: Node, src: &str) -> Option<String> {
    let name = node.child_by_field_name("name")?;
    let names = name
        .named_children(&mut name.walk())
        .filter(|child| !child.is_extra())
        .map(|child| identifier(child, src))
        .collect::<Option<Vec<_>>>()?;
    (!names.is_empty()).then(|| names.join("::"))
}

fn owner(node: Node, src: &str, current: &str) -> Option<String> {
    if node.kind() == "compilation_unit" {
        let mut prefix = String::new();
        for child in node
            .named_children(&mut node.walk())
            .filter(|child| !child.is_extra())
        {
            if child.kind() != "package_clause" || child.child_by_field_name("body").is_some() {
                break;
            }
            prefix = in_scope(&prefix, &package_name(child, src)?);
        }
        return (!prefix.is_empty()).then_some(prefix);
    }
    if node.kind() == "package_clause" && node.child_by_field_name("body").is_some() {
        return Some(in_scope(current, &package_name(node, src)?));
    }
    None
}

fn path(node: Node, src: &str, depth: usize) -> Option<String> {
    if depth >= 16 {
        return None;
    }
    match node.kind() {
        "identifier" | "type_identifier" => identifier(node, src).map(str::to_owned),
        "generic_type" => path(node.child_by_field_name("type")?, src, depth + 1),
        "stable_identifier" | "stable_type_identifier" => {
            let parts = node
                .named_children(&mut node.walk())
                .filter(|child| !child.is_extra())
                .map(|child| path(child, src, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            (!parts.is_empty()).then(|| parts.join("::"))
        }
        "field_expression" => {
            let base = path(node.child_by_field_name("value")?, src, depth + 1)?;
            let member = identifier(node.child_by_field_name("field")?, src)?;
            Some(in_scope(&base, member))
        }
        _ => None,
    }
}

fn type_path(node: Node, src: &str) -> Option<String> {
    let name = path(node, src, 0)?;
    imported_name(node, name, src, Namespace::Type)
}

#[derive(Clone, Copy)]
enum Namespace {
    Type,
    Term,
}

fn declares_name(node: Node, name: &str, src: &str, namespace: Namespace) -> bool {
    let declares = match namespace {
        Namespace::Type => matches!(
            node.kind(),
            "class_definition" | "trait_definition" | "enum_definition" | "type_definition"
        ),
        Namespace::Term => matches!(
            node.kind(),
            "object_definition"
                | "enum_definition"
                | "function_definition"
                | "function_declaration"
        ),
    };
    declares
        && node
            .child_by_field_name("name")
            .and_then(|node| identifier(node, src))
            == Some(name)
}

fn imported_name(at: Node, name: String, src: &str, namespace: Namespace) -> Option<String> {
    if let Some(absolute) = name.strip_prefix("_root_::") {
        return Some(format!("::{absolute}"));
    }
    let (head, tail) = name.split_once("::").unwrap_or((&name, ""));
    let mut child = at;
    let mut budget = 512usize;
    while let Some(parent) = child.parent() {
        if matches!(
            parent.kind(),
            "compilation_unit" | "template_body" | "block" | "indented_block"
        ) {
            let mut imported = None;
            for sibling in parent.named_children(&mut parent.walk()) {
                budget = budget.checked_sub(1)?;
                if declares_name(sibling, head, src, namespace) {
                    return Some(name);
                }
                if sibling.end_byte() <= child.start_byte()
                    && sibling.kind() == "import_declaration"
                    && let Some(binding) = import_items(sibling, src)
                        .into_iter()
                        .find(|item| item.local == head)
                {
                    let target = in_scope(&binding.module.replace('.', "::"), &binding.original);
                    imported = Some(if tail.is_empty() {
                        target
                    } else {
                        in_scope(&target, tail)
                    });
                }
            }
            if imported.is_some() {
                return imported;
            }
        }
        child = parent;
    }
    Some(name)
}

pub(super) fn type_site(node: Node, src: &str) -> Option<Site> {
    let name = type_path(node, src)?;
    let (scope, name) = match name.rsplit_once("::") {
        Some(("", name)) => ("::", name),
        Some(parts) => parts,
        None => ("", name.as_str()),
    };
    site(name, scope, line(node), col(node))
}

fn instance_type(node: Node) -> Option<Node> {
    if node.kind() != "instance_expression" {
        return None;
    }
    node.named_children(&mut node.walk()).find(|child| {
        matches!(
            child.kind(),
            "type_identifier" | "stable_type_identifier" | "generic_type"
        )
    })
}

fn call(node: Node, src: &str) -> Option<Site> {
    if node.kind() == "instance_expression" {
        return type_site(instance_type(node)?, src);
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let mut function = node.child_by_field_name("function")?;
    if function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    if function.kind() == "field_expression" {
        let name = function.child_by_field_name("field")?;
        let receiver = function.child_by_field_name("value")?;
        let owner = receiver_type(node, receiver, src)?;
        return site(identifier(name, src)?, &owner, line(name), col(name));
    }
    let name = identifier(function, src)?;
    if binding(node, name, src).is_some() {
        return None;
    }
    let target = imported_name(node, name.to_owned(), src, Namespace::Term)?;
    let (owner, name) = target
        .rsplit_once("::")
        .map_or(("", target.as_str()), |(owner, name)| {
            (if owner.is_empty() { "::" } else { owner }, name)
        });
    if owner.is_empty() || owner == "::" {
        site(name, owner, line(function), col(function))
    } else {
        // The selector can refer to a package member or a singleton member.
        site(
            name,
            &format!("{IMPORTED_MEMBER}{owner}"),
            line(function),
            col(function),
        )
    }
}

fn receiver_type(at: Node, receiver: Node, src: &str) -> Option<String> {
    if let Some(ty) = instance_type(receiver) {
        return type_path(ty, src);
    }
    if receiver.kind() == "parenthesized_expression" {
        let inner = receiver.named_child(0)?;
        if inner.kind() == "ascription_expression" {
            return type_path(inner.child_by_field_name("type")?, src);
        }
        return instance_type(inner).and_then(|ty| type_path(ty, src));
    }
    if let Some(name) = identifier(receiver, src) {
        if name == "this" {
            return Some("this".into());
        }
        if let Some(ty) = binding(at, name, src) {
            return ty;
        }
    }
    let receiver_path = path(receiver, src, 0)?;
    let head = receiver_path.split("::").next()?;
    if binding(at, head, src).is_some() {
        return None;
    }
    let path = imported_name(at, receiver_path, src, Namespace::Term)?;
    Some(format!("{SINGLETON_RECEIVER}{path}"))
}

// A known value with an unsupported type still shadows an outer function or object.
fn binding(at: Node, name: &str, src: &str) -> Option<Option<String>> {
    let mut child = at;
    let mut budget = 256usize;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "block" | "indented_block" | "compilation_unit" | "template_body" | "enum_body" => {
                let all_members = matches!(parent.kind(), "template_body" | "enum_body")
                    && parent
                        .parent()
                        .is_some_and(|owner| owner.kind() != "package_clause");
                if all_members {
                    for member in parent.named_children(&mut parent.walk()) {
                        let Some(next) = budget.checked_sub(1) else {
                            return Some(None);
                        };
                        budget = next;
                        if member != child
                            && let Some(ty) = local_type(member, name, src)
                        {
                            return Some(ty);
                        }
                    }
                } else {
                    let mut previous = child.prev_named_sibling();
                    while let Some(sibling) = previous {
                        let Some(next) = budget.checked_sub(1) else {
                            return Some(None);
                        };
                        budget = next;
                        if let Some(ty) = local_type(sibling, name, src) {
                            return Some(ty);
                        }
                        previous = sibling.prev_named_sibling();
                    }
                }
            }
            "function_definition" | "class_definition" | "enum_definition" | "trait_definition" => {
                if let Some(ty) = parameter_type(parent, name, src) {
                    return Some(ty);
                }
            }
            "lambda_expression" | "for_expression" | "case_clause" => return Some(None),
            _ => {}
        }
        child = parent;
    }
    None
}

fn parameter_type(node: Node, name: &str, src: &str) -> Option<Option<String>> {
    let key = if node.kind() == "function_definition" {
        "parameters"
    } else {
        "class_parameters"
    };
    for params in node.children_by_field_name(key, &mut node.walk()) {
        if !matches!(params.kind(), "parameters" | "class_parameters") {
            continue;
        }
        let mut cursor = params.walk();
        if let Some(param) = params
            .named_children(&mut cursor)
            .find(|param| field(*param, "name", src) == Some(name))
        {
            return Some(
                param
                    .child_by_field_name("type")
                    .and_then(|ty| type_path(ty, src)),
            );
        }
    }
    None
}

fn local_type(node: Node, name: &str, src: &str) -> Option<Option<String>> {
    if !matches!(node.kind(), "val_definition" | "var_definition") {
        return None;
    }
    let pattern = node.child_by_field_name("pattern")?;
    if identifier(pattern, src) != Some(name) {
        // A destructured name shadows outer symbols even when its type is unknown.
        let mut patterns = vec![pattern];
        while let Some(pattern) = patterns.pop() {
            if identifier(pattern, src) == Some(name) {
                return Some(None);
            }
            patterns.extend(pattern.named_children(&mut pattern.walk()));
        }
        return None;
    }
    if let Some(ty) = node.child_by_field_name("type") {
        return Some(type_path(ty, src));
    }
    Some(
        node.child_by_field_name("value")
            .and_then(instance_type)
            .and_then(|ty| type_path(ty, src)),
    )
}

fn imports(root: Node, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "import_declaration" {
            imports.extend(import_items(node, src));
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    imports.sort_by(|a, b| (a.line, &a.local).cmp(&(b.line, &b.local)));
    imports
}

fn import_items(node: Node, src: &str) -> Vec<Import> {
    let mut imports = Vec::new();
    let path = node
        .children_by_field_name("path", &mut node.walk())
        .filter(|child| child.is_named())
        .map(|child| identifier(child, src))
        .collect::<Option<Vec<_>>>();
    let Some(mut parts) = path else {
        return imports;
    };
    let selectors = node.named_children(&mut node.walk()).find(|child| {
        matches!(
            child.kind(),
            "namespace_selectors" | "namespace_wildcard" | "as_renamed_identifier"
        )
    });
    match selectors {
        None => {
            if let Some(name) = parts.pop() {
                walk::bind_import(&mut imports, node, &parts.join("."), name, name);
            }
        }
        Some(selectors) if selectors.kind() == "namespace_selectors" => {
            let module = parts.join(".");
            for selector in selectors.named_children(&mut selectors.walk()) {
                bind_selector(&mut imports, node, selector, &module, src);
            }
        }
        Some(selector) => bind_selector(&mut imports, node, selector, &parts.join("."), src),
    }
    imports
}

fn bind_selector(imports: &mut Vec<Import>, node: Node, selector: Node, module: &str, src: &str) {
    let binding = match selector.kind() {
        "namespace_wildcard" => Some(("*", "*")),
        "as_renamed_identifier" | "arrow_renamed_identifier" => selector
            .child_by_field_name("name")
            .and_then(|name| identifier(name, src))
            .zip(
                selector
                    .child_by_field_name("alias")
                    .and_then(|alias| identifier(alias, src)),
            ),
        _ => identifier(selector, src).map(|name| (name, name)),
    };
    if let Some((name, local)) = binding {
        walk::bind_import(imports, node, module, name, local);
    }
}

pub(super) fn resolve_target<T>(
    caller: &str,
    receiver: &str,
    name: &str,
    is_type: bool,
    lookup: impl Fn(&str, bool) -> Option<Option<T>>,
) -> Option<T> {
    let lexical = |path: &str, find: &dyn Fn(&str) -> Option<Option<T>>| {
        if let Some(absolute) = path
            .strip_prefix("::")
            .or_else(|| path.strip_prefix("_root_::"))
        {
            find(absolute)
        } else {
            lookup_lexical(caller, path, find)
        }
    };
    if receiver == "this" {
        let mut scope = caller;
        while let Some((parent, _)) = scope.rsplit_once("::") {
            if let Some(owner) = lookup(parent, true) {
                return owner.and_then(|_| lookup(&in_scope(parent, name), false).flatten());
            }
            scope = parent;
        }
        return None;
    }
    if is_type || receiver.is_empty() || receiver == "::" {
        let path = if receiver == "::" {
            format!("::{name}")
        } else {
            in_scope(receiver, name)
        };
        return lexical(&path, &|qualified| lookup(qualified, is_type)).flatten();
    }
    if let Some(scope) = receiver.strip_prefix(SINGLETON_RECEIVER) {
        return lexical(scope, &|qualified| {
            singleton_member(qualified, scope, name, &lookup)
        })
        .flatten();
    }
    if let Some(scope) = receiver.strip_prefix(IMPORTED_MEMBER) {
        return lexical(scope, &|qualified| {
            let package_member = lookup(&in_scope(qualified, name), false);
            let singleton_member = singleton_member(qualified, scope, name, &lookup);
            match (package_member, singleton_member) {
                (Some(_), Some(_)) => Some(None),
                (found, None) | (None, found) => found,
            }
        })
        .flatten();
    }
    lexical(receiver, &|qualified| {
        lookup(qualified, true)
            .map(|owner| owner.and_then(|_| lookup(&in_scope(qualified, name), false).flatten()))
    })
    .flatten()
}

fn singleton_member<T>(
    qualified: &str,
    source_path: &str,
    name: &str,
    lookup: impl Fn(&str, bool) -> Option<Option<T>>,
) -> Option<Option<T>> {
    let source_path = source_path
        .strip_prefix("::")
        .or_else(|| source_path.strip_prefix("_root_::"))
        .unwrap_or(source_path);
    let mut prefix = qualified.strip_suffix(source_path)?.to_owned();
    let mut components = source_path.split("::");
    while let Some(component) = components.next() {
        prefix.push_str(component);
        prefix.push('$');
        match lookup(&prefix, true) {
            Some(Some(_)) => {
                // After a singleton, selections are terms in that object.
                for nested in components {
                    prefix.push_str("::");
                    prefix.push_str(nested);
                    prefix.push('$');
                    if !matches!(lookup(&prefix, true), Some(Some(_))) {
                        return Some(None);
                    }
                }
                return Some(lookup(&in_scope(&prefix, name), false).flatten());
            }
            Some(None) => return Some(None),
            None => {
                prefix.pop();
                prefix.push_str("::");
            }
        }
    }
    None
}
