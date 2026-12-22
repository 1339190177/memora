use crate::lang::{self, Family};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

mod projection;
use projection::{Projection, Value, is_container, is_projection};

fn sole_expression(node: Node<'_>, expression: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let mut children = node
        .named_children(&mut cursor)
        .filter(|child| !child.is_extra());
    children.next() == Some(expression) && children.next().is_none()
}

pub(crate) fn function_boundary(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function"
            | "closure_expression"
            | "func_literal"
            | "function"
            | "function_definition"
            | "function_declaration"
            | "function_expression"
            | "function_item"
            | "generator_function"
            | "generator_function_declaration"
            | "lambda"
            | "lambda_expression"
            | "lambda_literal"
            | "method_definition"
            | "method_declaration"
            | "anonymous_function"
            | "class_body"
    )
}

/// Detect a call that supplies the enclosing function's return value directly.
fn returns_call(call: Node<'_>, definition: Node<'_>) -> bool {
    if call.kind() == "macro_invocation" {
        return false;
    }
    let owner = if definition.kind() == "variable_declarator" {
        definition
            .child_by_field_name("value")
            .unwrap_or(definition)
    } else {
        definition
    };
    let mut expression = call;
    let parent = loop {
        let Some(parent) = expression.parent() else {
            return false;
        };
        if matches!(
            parent.kind(),
            "parenthesized_expression" | "parenthesized" | "expression_list"
        ) && sole_expression(parent, expression)
        {
            expression = parent;
        } else {
            break parent;
        }
    };
    if owner.kind() == "arrow_function" && owner.child_by_field_name("body") == Some(expression) {
        return true;
    }
    if owner.kind() == "function_item" && owner.child_by_field_name("body") == Some(parent) {
        let mut cursor = parent.walk();
        if parent
            .named_children(&mut cursor)
            .filter(|child| !child.is_extra())
            .last()
            == Some(expression)
        {
            return true;
        }
    }
    if !matches!(parent.kind(), "return_statement" | "return_expression")
        || !sole_expression(parent, expression)
    {
        return false;
    }
    let mut ancestor = parent.parent();
    while let Some(node) = ancestor {
        if node == owner {
            return true;
        }
        if function_boundary(node) {
            return false;
        }
        ancestor = node.parent();
    }
    false
}

fn opaque_expression(kind: &str) -> bool {
    matches!(
        kind,
        "match_expression"
            | "loop_expression"
            | "while_expression"
            | "for_expression"
            | "unsafe_block"
            | "async_block"
            | "ERROR"
    )
}

const MAX_DEPTH: usize = 64;
const MAX_VISITS: usize = 8192;
const MAX_BINDINGS: usize = 128;
const MAX_SOURCES: usize = 32;
const MAX_LOOP_PASSES: usize = 16;

type Span = (usize, usize);
type Sources = BTreeSet<Span>;
type Scope<'a> = BTreeMap<&'a str, Value<'a>>;

fn span(node: Node<'_>) -> Span {
    (node.start_byte(), node.end_byte())
}

fn children<'a>(
    node: Node<'a>,
    cursor: &mut tree_sitter::TreeCursor<'a>,
) -> impl Iterator<Item = Node<'a>> {
    node.named_children(cursor)
        .filter(|child| !child.is_extra())
}

#[derive(Clone, PartialEq, Eq)]
struct Locals<'a>(Vec<Scope<'a>>);

#[derive(Clone, Copy)]
enum Binding {
    Block,
    Function,
    Assign,
}

impl<'a> Locals<'a> {
    fn write(&mut self, name: &'a str, value: Value<'a>, binding: Binding) -> Result<(), ()> {
        let scope = match binding {
            Binding::Block => self.0.len() - 1,
            Binding::Function => 0,
            Binding::Assign => self
                .0
                .iter()
                .rposition(|scope| scope.contains_key(name))
                .unwrap_or(0),
        };
        self.0[scope].insert(name, value);
        self.check_size()
    }

    fn check_size(&self) -> Result<(), ()> {
        if self.0.iter().map(BTreeMap::len).sum::<usize>() > MAX_BINDINGS {
            return Err(());
        }
        Ok(())
    }

    fn read(&self, name: &str) -> Value<'a> {
        self.0
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .cloned()
            .unwrap_or_default()
    }

    fn invalidate(&mut self) {
        for value in self.0.iter_mut().flat_map(BTreeMap::values_mut) {
            *value = Value::default();
        }
    }

    fn join(&mut self, other: Self) -> Result<(), ()> {
        for (scope, other) in self.0.iter_mut().zip(other.0) {
            for (name, value) in other {
                scope.entry(name).or_default().join(value);
            }
        }
        self.check_size()
    }
}

fn join_path<'a>(paths: &mut Option<Locals<'a>>, locals: Locals<'a>) -> Result<(), ()> {
    if let Some(paths) = paths {
        paths.join(locals)
    } else {
        *paths = Some(locals);
        Ok(())
    }
}

struct LoopTransfers<'a> {
    scope_count: usize,
    breaks: Option<Locals<'a>>,
    continues: Option<Locals<'a>>,
}

#[derive(Clone, Copy)]
enum LoopTransfer {
    Break,
    Continue,
}

impl LoopTransfer {
    fn of(node: Node<'_>) -> Option<Self> {
        match node.kind() {
            "break_statement" | "break_expression" => Some(Self::Break),
            "continue_statement" | "continue_expression" => Some(Self::Continue),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Analysis {
    returned: Sources,
    forwarded: BTreeSet<Span>,
    // Keep explicit direct returns within syntax this pass doesn't model.
    opaque: BTreeMap<usize, usize>,
}

pub(crate) struct ValueFlow<'tree> {
    definition: Node<'tree>,
    analysis: Option<Analysis>,
}

impl<'tree> ValueFlow<'tree> {
    pub(crate) fn collect(family: Family, definition: Node<'tree>, src: &str) -> Self {
        Self {
            definition,
            analysis: analyze(family, definition, src).ok(),
        }
    }

    pub(crate) fn returns(&self, call: Node<'_>) -> bool {
        match &self.analysis {
            Some(analysis) if analysis.returned.contains(&span(call)) => true,
            Some(analysis) => {
                analysis
                    .opaque
                    .range(..=call.start_byte())
                    .next_back()
                    .is_some_and(|(_, end)| call.end_byte() <= *end)
                    && returns_call(call, self.definition)
            }
            None => returns_call(call, self.definition),
        }
    }

    pub(crate) fn forwards_parameter(&self, family: Family, call: Node<'_>, src: &str) -> bool {
        if supports_value_flow(family) {
            return self
                .analysis
                .as_ref()
                .is_some_and(|analysis| analysis.forwarded.contains(&span(call)));
        }
        if family == Family::Zig {
            return lang::zig::forwards_parameter(call, src);
        }
        super::forwards_parameter(call, src)
    }
}

fn supports_value_flow(family: Family) -> bool {
    matches!(
        family,
        Family::Rust | Family::JavaScript | Family::TypeScript | Family::Python | Family::Go
    )
}

fn analyze(family: Family, definition: Node<'_>, src: &str) -> Result<Analysis, ()> {
    if !supports_value_flow(family) {
        return Err(());
    }
    let owner = if definition.kind() == "variable_declarator" {
        definition.child_by_field_name("value").ok_or(())?
    } else {
        definition
    };
    if !function_boundary(owner) {
        return Err(());
    }
    let body = owner.child_by_field_name("body").ok_or(())?;
    let mut analyzer = Analyzer {
        src,
        family,
        remaining: MAX_VISITS,
        analysis: Analysis::default(),
        parameters: BTreeSet::new(),
        loops: Vec::new(),
    };
    let mut locals = Locals(vec![Scope::new()]);
    analyzer.seed_parameters(owner, &mut locals)?;
    if family == Family::Rust
        || (owner.kind() == "arrow_function" && body.kind() != "statement_block")
    {
        let sources = analyzer.value(body, &mut locals, 0)?;
        analyzer.analysis.returned.extend(sources.sources);
    } else {
        analyzer.statement(body, &mut locals, 0)?;
    }
    Ok(analyzer.analysis)
}

struct Analyzer<'a> {
    src: &'a str,
    family: Family,
    remaining: usize,
    analysis: Analysis,
    parameters: BTreeSet<Span>,
    loops: Vec<LoopTransfers<'a>>,
}

impl<'a> Analyzer<'a> {
    fn seed_parameters(&mut self, owner: Node<'_>, locals: &mut Locals<'a>) -> Result<(), ()> {
        if let Some(parameter) = owner.child_by_field_name("parameter") {
            self.seed_parameter(parameter, locals)?;
        }
        let Some(parameters) = owner.child_by_field_name("parameters") else {
            return Ok(());
        };
        let mut cursor = parameters.walk();
        for parameter in children(parameters, &mut cursor) {
            let pattern = match parameter.kind() {
                "parameter_declaration" | "variadic_parameter_declaration" => {
                    let mut names = parameter.walk();
                    for name in parameter.children_by_field_name("name", &mut names) {
                        self.seed_parameter(name, locals)?;
                    }
                    None
                }
                "parameter" | "required_parameter" | "optional_parameter" => parameter
                    .child_by_field_name("pattern")
                    .or_else(|| parameter.child_by_field_name("name")),
                "default_parameter" | "typed_default_parameter" => {
                    parameter.child_by_field_name("name")
                }
                "typed_parameter" => parameter.named_child(0),
                "identifier" | "assignment_pattern" | "array_pattern" | "object_pattern"
                | "rest_pattern" | "list_splat_pattern" => Some(parameter),
                _ => None,
            };
            if let Some(pattern) = pattern {
                self.seed_parameter(pattern, locals)?;
            }
        }
        Ok(())
    }

    fn seed_parameter(&mut self, pattern: Node<'_>, locals: &mut Locals<'a>) -> Result<(), ()> {
        let origin = span(pattern);
        self.parameters.insert(origin);
        let mut bound = Locals(vec![Scope::new()]);
        self.bind(
            pattern,
            &Value::origin(origin),
            &mut bound,
            Binding::Block,
            0,
        )?;
        locals.join(bound)
    }

    fn visit(&mut self, depth: usize) -> Result<(), ()> {
        if depth > MAX_DEPTH || self.remaining == 0 {
            return Err(());
        }
        self.remaining -= 1;
        Ok(())
    }

    fn block(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        tail: bool,
        depth: usize,
    ) -> Result<(bool, Value<'a>), ()> {
        let scoped = self.family != Family::Python && node.kind() != "statement_list";
        if scoped {
            locals.0.push(Scope::new());
        }
        let mut cursor = node.walk();
        let mut statements = children(node, &mut cursor).peekable();
        let mut falls_through = true;
        let mut sources = Value::default();
        while falls_through && let Some(mut statement) = statements.next() {
            if tail && statements.peek().is_none() {
                if statement.kind() == "expression_statement"
                    && !lang::text(statement, self.src).trim_end().ends_with(';')
                    && let Some(expression) = statement.named_child(0)
                {
                    statement = expression;
                }
                if !matches!(
                    statement.kind(),
                    "let_declaration"
                        | "expression_statement"
                        | "return_expression"
                        | "assignment_expression"
                        | "compound_assignment_expr"
                ) {
                    sources = self.value(statement, locals, depth + 1)?;
                    break;
                }
            }
            falls_through = self.statement(statement, locals, depth + 1)?;
        }
        if scoped {
            locals.0.pop();
        }
        Ok((falls_through, sources))
    }

    fn statement(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<bool, ()> {
        self.visit(depth)?;
        let field = |name| node.child_by_field_name(name);
        let mut cursor = node.walk();
        match node.kind() {
            "statement_block" | "block" | "statement_list" => {
                return Ok(self.block(node, locals, false, depth)?.0);
            }
            "return_statement" | "return_expression" => {
                if let Some(expression) = children(node, &mut cursor).next() {
                    let sources = self.value(expression, locals, depth + 1)?;
                    self.analysis.returned.extend(sources.sources);
                }
                return Ok(false);
            }
            "raise_statement" | "throw_statement" => return Ok(false),
            _ if let Some(transfer) = LoopTransfer::of(node)
                && let Some(frame) = self.loops.last_mut() =>
            {
                let mut path = locals.clone();
                path.0.truncate(frame.scope_count);
                let paths = match transfer {
                    LoopTransfer::Break => &mut frame.breaks,
                    LoopTransfer::Continue => &mut frame.continues,
                };
                join_path(paths, path)?;
                return Ok(false);
            }
            "if_statement" | "if_expression" => {
                return Ok(self.branch(node, locals, false, depth)?.0);
            }
            "while_statement" | "while_expression" => return self.while_loop(node, locals, depth),
            "expression_statement"
            | "lexical_declaration"
            | "variable_declaration"
            | "var_declaration"
            | "var_spec_list" => {
                for child in children(node, &mut cursor) {
                    if !self.statement(child, locals, depth + 1)? {
                        return Ok(false);
                    }
                }
            }
            "variable_declarator" => {
                let binding = if node
                    .parent()
                    .is_some_and(|parent| parent.kind() == "variable_declaration")
                {
                    Binding::Function
                } else {
                    Binding::Block
                };
                if !matches!(binding, Binding::Function) || field("value").is_some() {
                    self.assign(field("name"), field("value"), locals, binding, depth)?;
                }
            }
            "let_declaration" => {
                if let Some(alternative) = field("alternative") {
                    self.opaque(alternative, locals);
                }
                self.assign(
                    field("pattern"),
                    field("value"),
                    locals,
                    Binding::Block,
                    depth,
                )?;
            }
            "var_spec" => {
                let mut fields = node.walk();
                self.assign_list(
                    node.children_by_field_name("name", &mut fields),
                    field("value"),
                    locals,
                    Binding::Block,
                    depth,
                )?;
            }
            "short_var_declaration" | "assignment_statement" => {
                if let Some(lhs) = field("left") {
                    let (binding, rhs) = if node.kind() == "short_var_declaration" {
                        (Binding::Block, field("right"))
                    } else {
                        let rhs = field("operator")
                            .filter(|op| op.kind() == "=")
                            .and_then(|_| field("right"));
                        (Binding::Assign, rhs)
                    };
                    self.assign_list(children(lhs, &mut cursor), rhs, locals, binding, depth)?;
                }
            }
            "assignment_expression" | "assignment" => {
                if self.family != Family::Python || field("right").is_some() {
                    self.assign(
                        field("left"),
                        field("right"),
                        locals,
                        Binding::Assign,
                        depth,
                    )?;
                }
            }
            "augmented_assignment"
            | "augmented_assignment_expression"
            | "compound_assignment_expr"
            | "update_expression" => {
                self.assign(
                    field("left").or_else(|| field("argument")),
                    None,
                    locals,
                    Binding::Assign,
                    depth,
                )?;
            }
            kind if function_boundary(node)
                || matches!(
                    kind,
                    "class_definition" | "class_declaration" | "decorated_definition"
                ) =>
            {
                // A nested declaration can shadow a binding, but its body
                // belongs to a separate callable.
                let name =
                    field("name").or_else(|| field("definition")?.child_by_field_name("name"));
                if let Some(name) = name {
                    self.bind(name, &Value::default(), locals, Binding::Block, depth + 1)?;
                }
            }
            kind if kind.ends_with("_statement") || opaque_expression(kind) => {
                self.opaque(node, locals);
            }
            _ => self.invalidate_on_write(node, locals, depth + 1)?,
        }
        Ok(true)
    }

    fn opaque(&mut self, node: Node<'_>, locals: &mut Locals<'a>) {
        self.analysis
            .opaque
            .insert(node.start_byte(), node.end_byte());
        locals.invalidate();
    }

    fn while_loop(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<bool, ()> {
        let (Some(condition), Some(body)) = (
            node.child_by_field_name("condition"),
            node.child_by_field_name("body"),
        ) else {
            self.opaque(node, locals);
            return Ok(true);
        };
        if node.child_by_field_name("alternative").is_some()
            || matches!(condition.kind(), "let_condition" | "let_chain")
        {
            self.opaque(node, locals);
            return Ok(true);
        }
        let literal = self.literal_condition(condition);
        if literal == Some(false) {
            return Ok(true);
        }
        if self.has_unsupported_loop_transfer(body, true, depth + 1)? {
            self.opaque(node, locals);
            return Ok(true);
        }

        // An unknown condition can fail immediately or after any completed iteration.
        let condition_can_fail = literal != Some(true);
        let mut head = locals.clone();
        let mut exits = None;
        for _ in 0..MAX_LOOP_PASSES {
            let mut iteration = head.clone();
            self.invalidate_on_write(condition, &mut iteration, depth + 1)?;
            if condition_can_fail {
                join_path(&mut exits, iteration.clone())?;
            }
            self.loops.push(LoopTransfers {
                scope_count: locals.0.len(),
                breaks: None,
                continues: None,
            });
            let falls_through = self.statement(body, &mut iteration, depth + 1)?;
            let frame = self.loops.pop().ok_or(())?;
            if let Some(path) = frame.breaks {
                join_path(&mut exits, path)?;
            }
            let mut back_edge = frame.continues;
            if falls_through {
                join_path(&mut back_edge, iteration)?;
            }
            let Some(back_edge) = back_edge else {
                return Ok(Self::leave_loop(locals, exits));
            };
            let mut next = head.clone();
            next.join(back_edge)?;
            if next == head {
                return Ok(Self::leave_loop(locals, exits));
            }
            head = next;
        }
        self.opaque(node, locals);
        Ok(exits.is_some())
    }

    fn leave_loop(locals: &mut Locals<'a>, exits: Option<Locals<'a>>) -> bool {
        if let Some(exits) = exits {
            *locals = exits;
            true
        } else {
            false
        }
    }

    fn literal_condition(&self, mut node: Node<'_>) -> Option<bool> {
        loop {
            match node.kind() {
                "true" => return Some(true),
                "false" => return Some(false),
                "boolean_literal" => return Some(lang::text(node, self.src) == "true"),
                "parenthesized_expression" => {
                    let mut cursor = node.walk();
                    let mut parts = children(node, &mut cursor);
                    let expression = parts.next()?;
                    if parts.next().is_some() {
                        return None;
                    }
                    node = expression;
                }
                _ => return None,
            }
        }
    }

    // Reject transfers whose targets or enclosing statements this pass cannot model.
    fn has_unsupported_loop_transfer(
        &mut self,
        node: Node<'_>,
        statement: bool,
        depth: usize,
    ) -> Result<bool, ()> {
        self.visit(depth)?;
        let mut cursor = node.walk();
        if LoopTransfer::of(node).is_some() {
            return Ok(!statement || children(node, &mut cursor).next().is_some());
        }
        if !function_boundary(node) {
            let walks_arms = !node
                .child_by_field_name("condition")
                .is_some_and(|node| matches!(node.kind(), "let_condition" | "let_chain"));
            for child in children(node, &mut cursor) {
                let child_is_statement = statement
                    && match node.kind() {
                        "block"
                        | "statement_block"
                        | "statement_list"
                        | "expression_statement"
                        | "else_clause" => true,
                        "if_statement" | "if_expression" | "elif_clause" => {
                            let mut fields = node.walk();
                            walks_arms
                                && (node.child_by_field_name("consequence") == Some(child)
                                    || node
                                        .children_by_field_name("alternative", &mut fields)
                                        .any(|alternative| alternative == child))
                        }
                        "while_statement" | "while_expression" => {
                            walks_arms
                                && node.child_by_field_name("alternative").is_none()
                                && node.child_by_field_name("body") == Some(child)
                        }
                        _ => false,
                    };
                if self.has_unsupported_loop_transfer(child, child_is_statement, depth + 1)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn invalidate_on_write(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<(), ()> {
        self.visit(depth)?;
        if matches!(
            node.kind(),
            "assignment"
                | "assignment_expression"
                | "augmented_assignment"
                | "augmented_assignment_expression"
                | "compound_assignment_expr"
                | "assignment_statement"
                | "named_expression"
                | "update_expression"
                | "macro_invocation"
                | "ERROR"
        ) {
            locals.invalidate();
        } else if !function_boundary(node) {
            let mut cursor = node.walk();
            for child in children(node, &mut cursor) {
                self.invalidate_on_write(child, locals, depth + 1)?;
            }
            if !self.parameters.is_empty()
                && matches!(node.kind(), "call" | "call_expression")
                && let Some(arguments) = node.child_by_field_name("arguments")
                && self.arguments_forward_parameter(arguments, locals, depth + 1)?
            {
                self.analysis.forwarded.insert(span(node));
            }
        }
        Ok(())
    }

    fn assign(
        &mut self,
        lhs: Option<Node<'_>>,
        rhs: Option<Node<'_>>,
        locals: &mut Locals<'a>,
        binding: Binding,
        depth: usize,
    ) -> Result<(), ()> {
        let sources = self.optional_value(rhs, locals, depth + 1)?;
        if let Some(lhs) = lhs {
            self.bind(lhs, &sources, locals, binding, depth + 1)?;
        }
        Ok(())
    }

    fn assign_list<'tree>(
        &mut self,
        names: impl Iterator<Item = Node<'tree>>,
        rhs: Option<Node<'_>>,
        locals: &mut Locals<'a>,
        binding: Binding,
        depth: usize,
    ) -> Result<(), ()> {
        let mut values = Vec::new();
        if let Some(rhs) = rhs {
            let mut cursor = rhs.walk();
            for value in children(rhs, &mut cursor).take(MAX_BINDINGS + 1) {
                values.push(self.value(value, locals, depth + 1)?);
            }
        }
        let empty = Value::default();
        for (index, name) in names.enumerate() {
            let value = if values.len() == 1 {
                values.first()
            } else {
                values.get(index)
            };
            self.bind(name, value.unwrap_or(&empty), locals, binding, depth + 1)?;
        }
        Ok(())
    }

    fn bind(
        &mut self,
        node: Node<'_>,
        value: &Value<'a>,
        locals: &mut Locals<'a>,
        binding: Binding,
        depth: usize,
    ) -> Result<(), ()> {
        self.visit(depth)?;
        let mut cursor = node.walk();
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                locals.write(lang::text(node, self.src), value.clone(), binding)?;
            }
            "pair_pattern" | "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(target) = node
                    .child_by_field_name("value")
                    .or_else(|| node.child_by_field_name("left"))
                {
                    self.bind(target, value, locals, binding, depth + 1)?;
                }
            }
            "object_pattern" => {
                for child in children(node, &mut cursor) {
                    let key = match child.kind() {
                        "shorthand_property_identifier_pattern" => Some(child),
                        "pair_pattern" => child.child_by_field_name("key"),
                        "object_assignment_pattern" => child.child_by_field_name("left"),
                        _ => None,
                    };
                    let member = key.and_then(|key| self.projection_key(key, false));
                    self.bind(child, &value.project(member), locals, binding, depth + 1)?;
                }
            }
            "array_pattern" | "list_pattern" | "tuple_pattern" | "pattern_list" => {
                let mut index = 0;
                let mut position_known = true;
                for child in node.children(&mut cursor).filter(|child| !child.is_extra()) {
                    if !child.is_named() {
                        index += usize::from(child.kind() == ",");
                        continue;
                    }
                    position_known &= !matches!(
                        child.kind(),
                        "rest_pattern" | "list_splat_pattern" | "remaining_field_pattern"
                    );
                    let element = value.project(position_known.then_some(Projection::Index(index)));
                    self.bind(child, &element, locals, binding, depth + 1)?;
                }
            }
            "rest_pattern" | "list_splat_pattern" => {
                let value = value.project(None);
                for child in children(node, &mut cursor) {
                    self.bind(child, &value, locals, binding, depth + 1)?;
                }
            }
            "mut_pattern" => {
                for child in children(node, &mut cursor) {
                    self.bind(child, value, locals, binding, depth + 1)?;
                }
            }
            "mutable_specifier" | "remaining_field_pattern" | "_" => {}
            _ => locals.invalidate(),
        }
        Ok(())
    }

    fn optional_value(
        &mut self,
        node: Option<Node<'_>>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<Value<'a>, ()> {
        node.map(|node| self.value(node, locals, depth))
            .unwrap_or_else(|| Ok(Value::default()))
    }

    fn value(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        depth: usize,
    ) -> Result<Value<'a>, ()> {
        self.visit(depth)?;
        let mut cursor = node.walk();
        let field = |name| node.child_by_field_name(name);
        match node.kind() {
            "call" | "call_expression" => {
                self.invalidate_on_write(node, locals, depth + 1)?;
                Ok(Value::origin(span(node)))
            }
            "identifier" | "shorthand_property_identifier" => {
                Ok(locals.read(lang::text(node, self.src)))
            }
            kind if is_projection(kind) => {
                let (receiver, key, computed) = self.projection(node);
                let value = self.optional_value(receiver, locals, depth + 1)?;
                if computed && let Some(key) = key {
                    self.invalidate_on_write(key, locals, depth + 1)?;
                }
                Ok(value.project(key.and_then(|key| self.projection_key(key, computed))))
            }
            kind if is_container(kind) => self.container(node, locals, depth, Self::value),
            "spread_element" | "list_splat" | "dictionary_splat" => {
                self.optional_value(children(node, &mut cursor).next(), locals, depth + 1)
            }
            "parenthesized"
            | "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "await"
            | "await_expression" => {
                self.optional_value(children(node, &mut cursor).next(), locals, depth + 1)
            }
            "expression_list" if node.named_child_count() == 1 || self.family == Family::Go => {
                let mut sources = Value::default();
                for child in children(node, &mut cursor) {
                    sources.join(self.value(child, locals, depth + 1)?);
                }
                Ok(sources)
            }
            "block" if self.family == Family::Rust => Ok(self.block(node, locals, true, depth)?.1),
            "ternary_expression" | "conditional_expression" | "if_expression" => {
                Ok(self.branch(node, locals, true, depth)?.1)
            }
            "while_expression" => {
                self.while_loop(node, locals, depth)?;
                Ok(Value::default())
            }
            "binary_expression" | "boolean_operator"
                if matches!(
                    self.family,
                    Family::JavaScript | Family::TypeScript | Family::Python
                ) && field("operator")
                    .is_some_and(|operator| matches!(operator.kind(), "||" | "??" | "or")) =>
            {
                let mut sources = self.optional_value(field("left"), locals, depth + 1)?;
                let mut rhs_locals = locals.clone();
                sources.join(self.optional_value(field("right"), &mut rhs_locals, depth + 1)?);
                locals.join(rhs_locals)?;
                Ok(sources)
            }
            kind if opaque_expression(kind) => {
                self.opaque(node, locals);
                Ok(Value::default())
            }
            _ => {
                self.invalidate_on_write(node, locals, depth + 1)?;
                Ok(Value::default())
            }
        }
    }

    fn branch(
        &mut self,
        node: Node<'_>,
        locals: &mut Locals<'a>,
        value: bool,
        depth: usize,
    ) -> Result<(bool, Value<'a>), ()> {
        let field = |name| node.child_by_field_name(name);
        let mut cursor = node.walk();
        let python_expression = node.kind() == "conditional_expression";
        let (condition, consequence, alternative) = if python_expression {
            let mut parts = children(node, &mut cursor);
            let consequence = parts.next();
            (parts.next(), consequence, parts.next())
        } else {
            (
                field("condition"),
                field("consequence"),
                field("alternative"),
            )
        };
        if condition.is_some_and(|node| matches!(node.kind(), "let_condition" | "let_chain")) {
            self.opaque(node, locals);
            return Ok((true, Value::default()));
        }
        let go_scope = self.family == Family::Go;
        if go_scope {
            locals.0.push(Scope::new());
            if let Some(initializer) = field("initializer") {
                self.statement(initializer, locals, depth + 1)?;
            }
        }
        if let Some(condition) = condition {
            self.invalidate_on_write(condition, locals, depth + 1)?;
        }
        let literal = if go_scope {
            None
        } else {
            condition.and_then(|condition| self.literal_condition(condition))
        };
        let mut sources = Value::default();
        let mut continued = None;
        if literal != Some(false) {
            self.arm(
                consequence,
                locals,
                value,
                depth,
                &mut continued,
                &mut sources,
            )?;
        }
        if literal != Some(true) {
            if self.family == Family::Python && !python_expression {
                let mut has_fallthrough = true;
                let mut cursor = node.walk();
                for clause in node.children_by_field_name("alternative", &mut cursor) {
                    let matches = if let Some(condition) = clause.child_by_field_name("condition") {
                        self.invalidate_on_write(condition, locals, depth + 1)?;
                        self.literal_condition(condition)
                    } else {
                        Some(true)
                    };
                    if matches != Some(false) {
                        let arm = clause
                            .child_by_field_name("consequence")
                            .or_else(|| clause.child_by_field_name("body"));
                        self.arm(arm, locals, value, depth, &mut continued, &mut sources)?;
                    }
                    if matches == Some(true) {
                        has_fallthrough = false;
                        break;
                    }
                }
                if has_fallthrough {
                    self.arm(None, locals, value, depth, &mut continued, &mut sources)?;
                }
            } else {
                let alternative = alternative.and_then(|arm| {
                    if arm.kind() == "else_clause" {
                        let mut cursor = arm.walk();
                        children(arm, &mut cursor).next()
                    } else {
                        Some(arm)
                    }
                });
                self.arm(
                    alternative,
                    locals,
                    value,
                    depth,
                    &mut continued,
                    &mut sources,
                )?;
            }
        }
        let falls_through = continued.is_some();
        if let Some(continued) = continued {
            *locals = continued;
        }
        if go_scope {
            locals.0.pop();
        }
        Ok((falls_through, sources))
    }

    fn arm(
        &mut self,
        node: Option<Node<'_>>,
        locals: &Locals<'a>,
        value: bool,
        depth: usize,
        continued: &mut Option<Locals<'a>>,
        sources: &mut Value<'a>,
    ) -> Result<(), ()> {
        let mut arm = locals.clone();
        let falls_through = match node {
            Some(node) if value && node.kind() == "block" && self.family == Family::Rust => {
                let (falls_through, tail) = self.block(node, &mut arm, true, depth + 1)?;
                sources.join(tail);
                falls_through
            }
            Some(node) if value => {
                sources.join(self.value(node, &mut arm, depth + 1)?);
                true
            }
            Some(node) => self.statement(node, &mut arm, depth + 1)?,
            None => true,
        };
        if falls_through {
            join_path(continued, arm)?;
        }
        Ok(())
    }
}
