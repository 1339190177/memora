use super::{Analyzer, Locals, MAX_SOURCES, Sources, Span, children};
use crate::lang::{self, Family};
use std::collections::BTreeMap;
use tree_sitter::Node;

const MAX_PROJECTIONS: usize = 32;

pub(super) fn is_container(kind: &str) -> bool {
    matches!(
        kind,
        "array"
            | "object"
            | "list"
            | "tuple"
            | "set"
            | "dictionary"
            | "array_expression"
            | "tuple_expression"
    )
}

pub(super) fn is_projection(kind: &str) -> bool {
    matches!(
        kind,
        "attribute"
            | "member_expression"
            | "field_expression"
            | "selector_expression"
            | "subscript_expression"
            | "subscript"
            | "index_expression"
    )
}

fn merge_sources(into: &mut Sources, from: Sources) {
    into.extend(from);
    while into.len() > MAX_SOURCES {
        into.pop_last();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Projection<'a> {
    Field(&'a str),
    Index(usize),
}

/// Direct origins and the distinct origins of fields in a local literal.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Value<'a> {
    pub(super) sources: Sources,
    contains_parameter: bool,
    projections: BTreeMap<Projection<'a>, Self>,
}

impl<'a> Value<'a> {
    pub(super) fn origin(source: Span) -> Self {
        Self {
            sources: Sources::from([source]),
            ..Self::default()
        }
    }

    pub(super) fn join(&mut self, other: Self) {
        self.merge(other);
        let mut remaining = MAX_PROJECTIONS;
        self.limit_projections(&mut remaining);
    }

    fn merge(&mut self, other: Self) {
        merge_sources(&mut self.sources, other.sources);
        self.contains_parameter |= other.contains_parameter;
        for (key, value) in other.projections {
            self.projections.entry(key).or_default().merge(value);
        }
    }

    fn limit_projections(&mut self, remaining: &mut usize) {
        self.projections.retain(|_, value| {
            if *remaining == 0 {
                return false;
            }
            *remaining -= 1;
            value.limit_projections(remaining);
            true
        });
    }

    pub(super) fn project(&self, key: Option<Projection<'a>>) -> Self {
        let mut value = key
            .and_then(|key| self.projections.get(&key))
            .cloned()
            .unwrap_or_default();
        merge_sources(&mut value.sources, self.sources.clone());
        value
    }
}

impl<'a> Analyzer<'a> {
    pub(super) fn projection<'tree>(
        &self,
        node: Node<'tree>,
    ) -> (Option<Node<'tree>>, Option<Node<'tree>>, bool) {
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            "member_expression" => (field("object"), field("property"), false),
            // Python attributes do not look up dictionary entries.
            "attribute" => (field("object"), None, false),
            "field_expression" => (field("value"), field("field"), false),
            "selector_expression" => (field("operand"), field("field"), false),
            "subscript_expression" => (field("object"), field("index"), true),
            "subscript" => {
                let mut cursor = node.walk();
                let mut indices = node.children_by_field_name("subscript", &mut cursor);
                let key = indices.next();
                (
                    field("value"),
                    key.filter(|_| indices.next().is_none()),
                    true,
                )
            }
            "index_expression" if self.family == Family::Go => {
                (field("operand"), field("index"), true)
            }
            "index_expression" => {
                let mut cursor = node.walk();
                let mut parts = children(node, &mut cursor);
                (parts.next(), parts.next(), true)
            }
            _ => (None, None, true),
        }
    }

    pub(super) fn projection_key(&self, key: Node<'_>, computed: bool) -> Option<Projection<'a>> {
        if key.kind() == "computed_property_name" {
            let mut cursor = key.walk();
            return self.projection_key(children(key, &mut cursor).next()?, true);
        }
        let raw = lang::text(key, self.src);
        match key.kind() {
            "number" | "integer" | "integer_literal" | "int_literal"
                if raw.bytes().all(|byte| byte.is_ascii_digit())
                    && (raw == "0" || !raw.starts_with('0')) =>
            {
                raw.parse().ok().map(Projection::Index)
            }
            "string" | "string_literal" => {
                let quote = raw.chars().next()?;
                if !matches!(quote, '"' | '\'') {
                    return None;
                }
                let field = raw.strip_prefix(quote)?.strip_suffix(quote)?;
                if field.contains(['\\', quote]) {
                    return None;
                }
                if matches!(self.family, Family::JavaScript | Family::TypeScript)
                    && let Ok(index) = field.parse::<usize>()
                    && (field == "0" || !field.starts_with('0'))
                    && field.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return Some(Projection::Index(index));
                }
                Some(Projection::Field(field))
            }
            "identifier"
            | "property_identifier"
            | "field_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
                if !computed && !raw.contains('\\') =>
            {
                Some(Projection::Field(raw))
            }
            _ => None,
        }
    }

    fn comes_from_parameter(&self, value: &Value<'a>) -> bool {
        value.contains_parameter
            || value
                .sources
                .iter()
                .any(|source| self.parameters.contains(source))
    }

    pub(super) fn container(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
        evaluate: fn(&mut Self, Node<'_>, &mut Locals<'a>, usize) -> Result<Value<'a>, ()>,
    ) -> Result<Value<'a>, ()> {
        let mut result = Value::default();
        let keyed = matches!(node.kind(), "object" | "dictionary");
        let mut positions_known =
            node.kind() != "set" && node.child_by_field_name("length").is_none();
        let mut index = 0;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor).filter(|child| !child.is_extra()) {
            if !child.is_named() {
                index += usize::from(child.kind() == ",");
                continue;
            }
            let spread = matches!(
                child.kind(),
                "spread_element" | "list_splat" | "dictionary_splat" | "parenthesized_list_splat"
            );
            let (mut key, expression) = if keyed && child.kind() == "pair" {
                let key = child.child_by_field_name("key");
                if let Some(key) = key.filter(|key| {
                    self.projection_key(*key, node.kind() == "dictionary")
                        .is_none()
                }) {
                    evaluate(self, key, locals, depth + 1)?;
                }
                (
                    key.and_then(|key| self.projection_key(key, node.kind() == "dictionary")),
                    child.child_by_field_name("value"),
                )
            } else if keyed {
                let key = if child.kind() == "method_definition" {
                    child.child_by_field_name("name")
                } else {
                    Some(child)
                };
                (
                    key.and_then(|key| self.projection_key(key, false)),
                    Some(child),
                )
            } else {
                (
                    (!spread && positions_known).then_some(Projection::Index(index)),
                    Some(child),
                )
            };
            if node.kind() == "object"
                && child.kind() == "pair"
                && matches!(key, Some(Projection::Field("__proto__")))
                && child
                    .child_by_field_name("key")
                    .is_some_and(|key| key.kind() != "computed_property_name")
            {
                // This syntax sets the prototype instead of defining an own property.
                key = None;
            }
            let value = match expression {
                Some(expression) => evaluate(self, expression, locals, depth + 1)?,
                None => Value::default(),
            };
            if let Some(key) = key {
                result.projections.insert(key, value);
            } else {
                result.contains_parameter |= self.comes_from_parameter(&value);
                if keyed {
                    // An unknown key can overwrite any earlier field.
                    result.contains_parameter |= result
                        .projections
                        .values()
                        .any(|value| self.comes_from_parameter(value));
                    result.projections.clear();
                } else if spread {
                    positions_known = false;
                }
            }
        }
        result.contains_parameter |= result
            .projections
            .values()
            .any(|value| self.comes_from_parameter(value));
        let mut remaining = MAX_PROJECTIONS;
        result.limit_projections(&mut remaining);
        Ok(result)
    }

    pub(super) fn arguments_forward_parameter(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<bool, ()> {
        self.visit(depth)?;
        let mut cursor = node.walk();
        for argument in children(node, &mut cursor) {
            let value = self.argument_value(argument, locals, depth + 1)?;
            if self.comes_from_parameter(&value) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn argument_value(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<Value<'a>, ()> {
        self.visit(depth)?;
        let mut cursor = node.walk();
        let child = match node.kind() {
            "identifier" | "shorthand_property_identifier" => {
                return Ok(locals.read(lang::text(node, self.src)));
            }
            kind if is_projection(kind) => {
                let (receiver, key, computed) = self.projection(node);
                let value = match receiver {
                    Some(receiver) => self.argument_value(receiver, locals, depth + 1)?,
                    None => Value::default(),
                };
                return Ok(value.project(key.and_then(|key| self.projection_key(key, computed))));
            }
            kind if is_container(kind) => {
                return self.container(node, locals, depth, Self::argument_value);
            }
            "keyword_argument" => node.child_by_field_name("value"),
            "spread_element"
            | "list_splat"
            | "parenthesized_list_splat"
            | "dictionary_splat"
            | "variadic_argument"
            | "parenthesized_expression"
            | "parenthesized"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => children(node, &mut cursor).next(),
            _ => None,
        };
        match child {
            Some(child) => self.argument_value(child, locals, depth + 1),
            None => Ok(Value::default()),
        }
    }
}
