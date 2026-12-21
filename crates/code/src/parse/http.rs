//! Evidence for a narrow POST JSON convention. Join the literal client
//! operation through its resolved wrapper to a tagged Rust match arm.
use super::text;
use crate::graph::Site;
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Http {
    pub requests: Vec<(String, usize, String)>,
    pub endpoints: Vec<(String, String)>,
    pub branches: Vec<Branch>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Branch {
    pub route: String,
    pub tag: String,
    pub operation: String,
    pub line: usize,
    pub site: usize,
    pub name: String,
    pub receiver: String,
}

fn literal<'a>(n: Node, src: &'a str) -> Option<&'a str> {
    if !matches!(n.kind(), "string" | "string_literal") {
        return None;
    }
    let raw = text(n, src);
    let s = raw.get(1..raw.len().checked_sub(1)?)?;
    (!s.is_empty()
        && s.len() <= 80
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./".contains(c))
        && !memora_storage::sensitive(s))
    .then_some(s)
}
fn prop<'a>(obj: Node<'a>, key: &str, src: &str) -> Option<Node<'a>> {
    let mut c = obj.walk();
    obj.named_children(&mut c).find_map(|p| {
        (text(p.child_by_field_name("key")?, src).trim_matches(['\'', '"']) == key)
            .then(|| p.child_by_field_name("value"))
            .flatten()
    })
}

fn wrapper(args: Node, src: &str, param: &str) -> Option<(String, String)> {
    let path = literal(args.named_child(0)?, src)?;
    let options = args.named_child(1)?;
    if !path.starts_with('/')
        || path.starts_with("//")
        || literal(prop(options, "method", src)?, src)? != "POST"
    {
        return None;
    }
    let body = prop(options, "body", src)?;
    if text(body.child_by_field_name("function")?, src) != "JSON.stringify" {
        return None;
    }
    let object = body.child_by_field_name("arguments")?.named_child(0)?;
    let mut c = object.walk();
    for field in object.named_children(&mut c) {
        let tag = match field.kind() {
            "shorthand_property_identifier" if text(field, src) == param => param,
            "pair" if text(field.child_by_field_name("value")?, src) == param => {
                text(field.child_by_field_name("key")?, src).trim_matches(['\'', '"'])
            }
            _ => continue,
        };
        if tag.len() <= 64 && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some((path.into(), tag.into()));
        }
    }
    None
}

fn ancestor<'a>(mut n: Node<'a>, kind: &str) -> Option<Node<'a>> {
    while let Some(p) = n.parent() {
        if p.kind() == kind {
            return Some(p);
        }
        if matches!(
            p.kind(),
            "function_item" | "function_declaration" | "arrow_function" | "function_expression"
        ) {
            break;
        }
        n = p;
    }
    None
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn attrs(mut node: Node, src: &str) -> String {
    let mut s = String::new();
    while let Some(prev) = node
        .prev_named_sibling()
        .filter(|n| n.kind() == "attribute_item")
    {
        s.push_str(&compact(text(prev, src)));
        node = prev;
    }
    s
}
fn attr<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let value = s.split_once(key)?.1.split_once('"')?.0;
    (!value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
    .then_some(value)
}

#[derive(Default)]
pub(super) struct Server {
    fields: HashMap<(String, String), String>,
    tags: HashMap<(String, String), (String, String)>,
    routes: HashMap<String, Option<String>>,
}

impl Server {
    pub(super) fn collect(root: Node, src: &str) -> Self {
        let mut server = Self::default();
        if root.kind() != "source_file" || !src.contains("serde") {
            return server;
        }
        let mut c = root.walk();
        for item in root.named_children(&mut c) {
            if item.kind() == "enum_item" {
                let attributes = attrs(item, src);
                let Some(tag) = attr(&attributes, "tag=\"") else {
                    continue;
                };
                if !attributes.contains("serde(") {
                    continue;
                }
                let rename = attr(&attributes, "rename_all=\"");
                if !matches!(rename, None | Some("snake_case")) {
                    continue;
                }
                let Some(name) = item.child_by_field_name("name") else {
                    continue;
                };
                let Some(body) = item.child_by_field_name("body") else {
                    continue;
                };
                let mut cursor = body.walk();
                for v in body.named_children(&mut cursor) {
                    let Some(id) = v.child_by_field_name("name") else {
                        continue;
                    };
                    let a = attrs(v, src);
                    if a.contains("skip") {
                        continue;
                    }
                    let variant = text(id, src);
                    let op = if let Some(custom) = attr(&a, "rename=\"") {
                        custom.into()
                    } else if rename.is_some() {
                        let mut snake = String::new();
                        for ch in variant.chars() {
                            if ch.is_ascii_uppercase() && !snake.is_empty() {
                                snake.push('_');
                            }
                            snake.push(ch.to_ascii_lowercase());
                        }
                        snake
                    } else {
                        variant.to_string()
                    };
                    if let Some(fields) = v.child_by_field_name("body") {
                        let mut c = fields.walk();
                        for field in fields.named_children(&mut c) {
                            if let (Some(id), Some(t)) = (
                                field.child_by_field_name("name"),
                                field.child_by_field_name("type"),
                            ) {
                                let ty = text(t, src);
                                if ty.len() <= 180
                                    && ty
                                        .chars()
                                        .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == ':')
                                {
                                    server.fields.insert(
                                        (
                                            format!("{}::{variant}", text(name, src)),
                                            text(id, src).into(),
                                        ),
                                        ty.into(),
                                    );
                                }
                            }
                        }
                    }
                    server
                        .tags
                        .insert((text(name, src).into(), variant.into()), (tag.into(), op));
                }
            }
        }
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.kind() == "match_arm"
                && let Some((key, path)) = route(n, src)
            {
                server
                    .routes
                    .entry(key)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(path));
            }
            let mut cursor = n.walk();
            stack.extend(
                n.named_children(&mut cursor)
                    .filter(|x| x.named_child_count() > 0),
            );
        }
        server
    }

    fn branch(&self, node: Node, src: &str, owner: &str, site: &Site) -> Option<Branch> {
        let route = self.routes.get(owner)?.as_ref()?;
        let arm = ancestor(node, "match_arm")?;
        let pattern = arm.child_by_field_name("pattern")?;
        let pattern = text(pattern, src);
        if pattern.contains('|') || pattern.contains(" if ") {
            return None;
        }
        let (ty, rest) = pattern.split_once("::")?;
        let variant = rest.split(['{', '(']).next()?.trim();
        let (tag, op) = self.tags.get(&(ty.into(), variant.into()))?;
        let matched = arm.parent()?.parent()?.child_by_field_name("value")?;
        let fun = ancestor(arm, "function_item")?;
        let params = fun.child_by_field_name("parameters")?;
        let mut cursor = params.walk();
        let arg = params
            .named_children(&mut cursor)
            .find(|p| p.kind() == "parameter")?;
        if text(arg.child_by_field_name("type")?, src) != ty
            || text(arg.child_by_field_name("pattern")?, src) != text(matched, src)
        {
            return None;
        }
        Some(Branch {
            route: route.clone(),
            tag: tag.clone(),
            operation: op.clone(),
            line: arm.start_position().row + 1,
            site: site.line,
            name: site.name.clone(),
            receiver: site.receiver.clone(),
        })
    }

    pub(super) fn pattern_type(&self, obj: Node, src: &str) -> Option<String> {
        let arm = ancestor(obj, "match_arm")?;
        let pattern = text(arm.child_by_field_name("pattern")?, src);
        let (variant, fields) = pattern.split_once('{')?;
        let local = text(obj, src);
        if !fields
            .trim_end_matches('}')
            .split(',')
            .any(|s| s.trim() == local)
        {
            return None;
        }
        self.fields
            .get(&(variant.trim().into(), local.into()))
            .cloned()
    }

    pub(super) fn record(&self, http: &mut Http, node: Node, src: &str, owner: &str, site: &Site) {
        if let Some(branch) = self.branch(node, src, owner, site) {
            http.branches.push(branch);
        }
        if site.name == "fetch" {
            record_endpoint(http, node, src, site);
        } else if let Some(args) = literal_args(node, site)
            && let Some(op) = args.named_child(0).and_then(|a| literal(a, src))
            && !op.contains(['/', '.'])
            && op.len() <= 64
            && op.starts_with(char::is_alphabetic)
        {
            http.requests
                .push((site.name.clone(), site.line, op.into()));
        }
    }
}

fn literal_args<'tree>(node: Node<'tree>, site: &Site) -> Option<Node<'tree>> {
    if node.kind() != "call_expression"
        || !site.receiver.is_empty()
        || node
            .child_by_field_name("function")
            .is_none_or(|n| n.kind() != "identifier")
    {
        return None;
    }
    let args = node
        .child_by_field_name("arguments")
        .filter(|a| a.kind() == "arguments")?;
    args.named_child(0)
        .is_some_and(|a| a.kind() == "string")
        .then_some(args)
}

pub(super) fn record_endpoint(http: &mut Http, node: Node, src: &str, site: &Site) {
    if site.name == "fetch"
        && let Some(args) = literal_args(node, site)
        && let Some(fun) = ancestor(node, "function_declaration")
        && let Some(param) = fun
            .child_by_field_name("parameters")
            .and_then(|p| p.named_child(0))
        && let Some(endpoint) = wrapper(
            args,
            src,
            text(param.child_by_field_name("pattern").unwrap_or(param), src),
        )
    {
        http.endpoints.push(endpoint);
    }
}

fn route(arm: Node, src: &str) -> Option<(String, String)> {
    let pattern = compact(text(arm.child_by_field_name("pattern")?, src));
    let path = pattern
        .strip_prefix("(&Method::Post,\"")
        .or_else(|| pattern.strip_prefix("(Method::Post,\""))?
        .strip_suffix("\")")?;
    if !path.starts_with('/')
        || path.len() > 80
        || !path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_-.".contains(c))
    {
        return None;
    }
    let fun = ancestor(arm, "function_item")?;
    let owner = ancestor(fun, "impl_item")?.child_by_field_name("type")?;
    let block = arm.child_by_field_name("value")?;
    let mut var = None;
    let mut cursor = block.walk();
    for stmt in block.named_children(&mut cursor) {
        if stmt.kind() == "let_declaration"
            && let Some(value) = stmt.child_by_field_name("value")
            && let Some(call) = if value.kind() == "try_expression" {
                value.named_child(0)
            } else {
                Some(value)
            }
            && let Some(f) = call.child_by_field_name("function")
            && matches!(
                text(f, src),
                "serde_json::from_reader" | "serde_json::from_slice" | "serde_json::from_str"
            )
        {
            let p = text(stmt.child_by_field_name("pattern")?, src);
            var = if value.kind() == "try_expression" {
                Some(p)
            } else {
                p.strip_prefix("Ok(").and_then(|s| s.strip_suffix(')'))
            };
        } else if let Some(cmd) = var {
            if stmt
                .child_by_field_name("pattern")
                .is_some_and(|pat| text(pat, src) == cmd)
            {
                return None;
            }
            let mut stack = vec![stmt];
            while let Some(n) = stack.pop() {
                if n.kind() == "call_expression"
                    && let Some(f) = n.child_by_field_name("function")
                    && let Some(method) = text(f, src).strip_prefix("self.")
                    && n.child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                        .is_some_and(|a| text(a, src) == cmd)
                {
                    return Some((format!("{}::{method}", text(owner, src)), path.into()));
                }
                let mut c = n.walk();
                stack.extend(n.named_children(&mut c));
            }
        }
    }
    None
}

// Tree-sitter treats JSON macro contents as tokens. Recognize only a
// direct call in a single-property object, not arbitrary macro bodies.
pub(super) fn json_value(
    node: Node,
    src: &str,
    types: &super::types::Types,
    owner: &str,
) -> Option<Site> {
    let outer = node.named_child(1)?;
    let object = outer.named_child(0)?;
    if object.kind() != "token_tree"
        || object.child(0)?.kind() != "{"
        || object.child(1)?.kind() != "string_literal"
        || object.child(2)?.kind() != ":"
    {
        return None;
    }
    let mut cursor = object.walk();
    let args = object
        .children(&mut cursor)
        .skip(3)
        .find(|n| n.kind() == "token_tree")?;
    if args.child(0)?.kind() != "("
        || !matches!(
            compact(&src[args.end_byte()..object.end_byte()]).as_str(),
            "}" | "?}"
        )
    {
        return None;
    }
    let name = args.prev_sibling()?;
    if name.kind() != "identifier" {
        return None;
    }
    let prefix = compact(&src[object.child(2)?.end_byte()..name.start_byte()]);
    let (receiver, inference) = if let Some(field) = prefix
        .strip_prefix("self.")
        .and_then(|v| v.strip_suffix('.'))
    {
        (
            types.field(owner, field, false)?,
            Some("field_type".to_owned()),
        )
    } else {
        let module = prefix.strip_suffix("::").filter(|v| {
            !v.is_empty()
                && v.len() <= 180
                && v.chars()
                    .all(|c| c.is_alphanumeric() || c == ':' || c == '_')
        })?;
        (module.to_owned(), None)
    };
    Some(Site {
        name: text(name, src).into(),
        line: name.start_position().row + 1,
        col: name.start_position().column + 1,
        returned: false,
        inferred_type: inference.as_ref().and_then(|_| {
            if receiver.chars().next().is_some_and(char::is_uppercase) {
                Some(receiver.clone())
            } else {
                None
            }
        }),
        receiver,
        inference,
    })
}
