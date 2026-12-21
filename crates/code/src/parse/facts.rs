//! Syntactic observations, scoped to an indexed function. Conditional sites
//! are marked, never lifted into unconditional preconditions.
use super::text;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Fact {
    kind: String,
    line: usize,
    #[serde(default)]
    col: usize,
    detail: String,
    nested: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conditions: Vec<String>,
}

fn literal<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    if !matches!(node.kind(), "string_literal" | "raw_string_literal") {
        return None;
    }
    let s = text(node, src);
    let (_, body) = s.split_once('"')?;
    Some(body.rsplit_once('"')?.0)
}

fn simple(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn observe(out: &mut Vec<Fact>, node: Node, nested: bool, kind: &str, detail: &str) {
    if detail.len() > 1200
        || detail.contains("//")
        || detail.contains("/*")
        || memora_storage::sensitive(detail)
    {
        return;
    }
    let value = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return;
    }
    out.push(Fact {
        kind: kind.into(),
        line: node.start_position().row + 1,
        col: node.start_position().column + 1,
        detail: value,
        nested,
        conditions: vec![],
    });
}

fn args(node: Node) -> Vec<Node> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .filter(|n| !n.is_extra())
        .collect()
}

// Only direct arguments count. In particular SQL in comments, examples,
// error messages, or an unrelated binding is not a write.
fn call(node: Node, src: &str, nested: bool, out: &mut Vec<Fact>) -> Option<()> {
    let function = node.child_by_field_name("function")?;
    let name = text(
        function.child_by_field_name("field").unwrap_or(function),
        src,
    )
    .rsplit("::")
    .next()?;
    let arguments = args(node.child_by_field_name("arguments")?);
    let receiver = function
        .child_by_field_name("value")
        .map(|r| text(r, src))
        .unwrap_or("");
    let receiver = if simple(receiver) { receiver } else { "_" };
    let checked = node.parent().is_some_and(|p| p.kind() == "try_expression");
    if checked
        && (name.starts_with("require")
            || name.starts_with("validate")
            || name.starts_with("ensure")
            || name.starts_with("check_")
            || name.starts_with("verify")
            || name.starts_with("authorize"))
    {
        observe(out, node, nested, "guard", name);
    }
    if name == "commit" && checked {
        observe(out, node, nested, "commit", receiver)
    }
    if checked
        && (matches!(
            name,
            "transaction" | "unchecked_transaction" | "transaction_with_behavior"
        ) || matches!(text(function,src).rsplit_once("::"), Some((ty,"new"|"new_unchecked")) if ty.rsplit("::").next()==Some("Transaction")))
        && let Some(binding) = node
            .parent()?
            .parent()
            .filter(|p| p.kind() == "let_declaration")
        && let Some(pattern) = binding.child_by_field_name("pattern")
    {
        observe(out, node, nested, "begin", text(pattern, src));
    }
    if matches!(
        name,
        "execute" | "execute_batch" | "query_row" | "prepare" | "prepare_cached" | "query" | "run"
    ) && let Some(sql) = arguments.first().and_then(|a| literal(*a, src))
        && !sql.contains("--")
        && !sql.contains("/*")
    {
        // Preparing a statement by itself does not execute it.
        if name.starts_with("prepare") {
            let parent = node.parent()?;
            let wrapped = if parent.kind() == "try_expression" {
                parent.parent()?
            } else {
                parent
            };
            if wrapped.kind() != "field_expression"
                || !matches!(
                    text(wrapped.child_by_field_name("field")?, src),
                    "execute" | "query" | "query_map" | "query_row" | "query_and_then"
                )
            {
                return None;
            }
        }
        let sql = sql.trim().trim_end_matches(';');
        if !sql.contains(';') {
            let verb = sql.split_whitespace().next()?.to_ascii_uppercase();
            if matches!(
                verb.as_str(),
                "UPDATE" | "INSERT" | "DELETE" | "REPLACE" | "SELECT"
            ) {
                observe(
                    out,
                    node,
                    nested,
                    if verb == "SELECT" { "select" } else { "write" },
                    &format!("{receiver} {sql}"),
                );
            }
        }
    }
    if (name.contains("event")
        || name.starts_with("emit")
        || name.starts_with("publish")
        || name.starts_with("audit"))
        && let Some(label) = arguments
            .iter()
            .find_map(|a| literal(*a, src).filter(|s| simple(s)))
    {
        let mut payload = vec![format!("{name}({label})")];
        for arg in arguments.iter().filter(|a| a.kind() == "macro_invocation") {
            if arg
                .child_by_field_name("macro")
                .map(|m| text(m, src).rsplit("::").next())
                != Some(Some("json"))
            {
                continue;
            }
            let Some(obj) = args(*arg)
                .into_iter()
                .find(|n| n.kind() == "token_tree")
                .and_then(|n| n.named_child(0))
            else {
                continue;
            };
            if obj.kind() != "token_tree" || !text(obj, src).starts_with('{') {
                continue;
            }
            // Only a literal boolean immediately followed by ',' or '}'.
            let mut cursor = obj.walk();
            let children: Vec<_> = obj.children(&mut cursor).collect();
            for part in children.windows(4) {
                if let Some(key) = literal(part[0], src).filter(|k| simple(k))
                    && part[1].kind() == ":"
                    && matches!(text(part[2], src), "true" | "false")
                    && matches!(part[3].kind(), "," | "}")
                {
                    payload.push(format!("{key}={}", text(part[2], src)));
                }
            }
        }
        observe(out, node, nested, "event", &payload.join(" "));
    }
    Some(())
}

fn inspect(node: Node, src: &str, nested: bool, test: bool, out: &mut Vec<Fact>) -> Option<()> {
    match node.kind() {
        "call_expression" if !test => call(node, src, nested, out)?,
        "macro_invocation" => {
            let name = text(node.child_by_field_name("macro")?, src)
                .rsplit("::")
                .next()?;
            let tokens = args(node).into_iter().find(|n| n.kind() == "token_tree")?;
            let s = text(tokens, src);
            let inner = s.get(1..s.len() - 1)?.trim();
            if test && matches!(name, "assert" | "assert_eq" | "assert_ne") {
                observe(out, node, nested, "assert", &format!("{name}({inner})"));
            } else if !test && name == "ensure" {
                let mut c = tokens.walk();
                let end = tokens
                    .children(&mut c)
                    .find(|a| a.kind() == ",")
                    .map(|n| n.start_byte())
                    .unwrap_or(tokens.end_byte() - 1);
                let predicate = &src[tokens.start_byte() + 1..end];
                observe(out, node, nested, "requires", predicate)
            }
        }
        "if_expression" if !test => {
            let cond = text(node.child_by_field_name("condition")?, src);
            let block = node.child_by_field_name("consequence")?;
            let first = args(block).first().copied()?;
            let expr = if first.kind() == "expression_statement" {
                first.named_child(0)?
            } else {
                first
            };
            let kind = match expr.kind() {
                "return_expression"
                    if text(expr, src)
                        .strip_prefix("return")?
                        .trim_start()
                        .starts_with("Err(") =>
                {
                    "reject_if"
                }
                "return_expression" => "return_if",
                "continue_expression" => "skip_if",
                "macro_invocation" if text(expr, src).contains("bail!") => "reject_if",
                _ => return None,
            };
            observe(out, node, nested, kind, cond);
        }
        "match_arm" if !test => {
            let pattern = text(node.child_by_field_name("pattern")?, src);
            let value = node.child_by_field_name("value")?;
            let result = if value.kind() == "block" {
                *args(value).last()?
            } else {
                value
            };
            let returned = text(result, src).trim_end_matches(',');
            let subject = text(node.parent()?.parent()?.child_by_field_name("value")?, src);
            let is_enum = |s: &str| {
                s.rsplit("::")
                    .next()
                    .and_then(|s| s.chars().next())
                    .is_some_and(|c| c.is_ascii_uppercase())
            };
            let variant = returned
                .strip_prefix("Ok(")
                .or_else(|| returned.strip_prefix("Some("))
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(returned);
            if is_enum(variant)
                && variant
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
                && (pattern.contains("::") || pattern.starts_with('(') || is_enum(pattern))
            {
                observe(
                    out,
                    node,
                    true,
                    "mapping",
                    &format!("match {subject} · {pattern} => {returned}"),
                );
            } else if pattern == "_"
                && (returned.starts_with("Err(") || returned.contains("bail!("))
            {
                observe(
                    out,
                    node,
                    true,
                    "reject_other",
                    &format!("match {subject} · _ => Err"),
                );
            }
        }
        _ => {}
    }
    Some(())
}

// A call on an else branch is not an additional prerequisite for the then
// branch. Preserve lexical alternatives, without claiming full control flow.
fn conditions(node: Node, src: &str) -> Vec<String> {
    let mut sites = Vec::new();
    let mut cursor = node;
    while let Some(parent) = cursor.parent() {
        if sites.len() == 3 || parent.kind() == "function_item" {
            break;
        }
        let context = match parent.kind() {
            "if_expression" => parent.child_by_field_name("condition").and_then(|cond| {
                if parent.child_by_field_name("consequence") == Some(cursor) {
                    Some(("if", cond))
                } else if parent.child_by_field_name("alternative") == Some(cursor) {
                    Some(("else of", cond))
                } else {
                    None
                }
            }),
            "match_arm" => parent.child_by_field_name("pattern").map(|p| ("arm", p)),
            _ => None,
        };
        if let Some((prefix, site)) = context {
            let s = text(site, src);
            if s.len() <= 240
                && !memora_storage::sensitive(s)
                && !s.contains("//")
                && !s.contains("/*")
            {
                sites.push(format!(
                    "{prefix} {}",
                    s.split_whitespace().collect::<Vec<_>>().join(" ")
                ));
            }
        }
        cursor = parent;
    }
    sites.reverse();
    sites
}

// Only identifier bindings cross a call edge. Never store arbitrary argument
// expressions (which can include literal data). Positions match parse::called.
#[derive(Default, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Flow {
    public: bool,
    params: Vec<Option<String>>,
    sites: Vec<Binding>,
    #[serde(default)]
    row_checks: Vec<RowCheck>,
    #[serde(default)]
    discarded: Vec<(usize, usize)>,
    shadowed: std::collections::BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Binding {
    line: usize,
    col: usize,
    args: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sql_args: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sql_values: Vec<Option<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    literal_args: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receiver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    iterator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sql_start: Option<(usize, usize)>,
    nested: bool,
    conditions: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct RowCheck {
    write: (usize, usize),
    check: (usize, usize),
    binding: String,
    #[serde(default)]
    success_branch: Option<String>,
    #[serde(default)]
    branch_end: Option<(usize, usize)>,
    #[serde(default)]
    direct_call: Option<(usize, usize)>,
}

// A row-count postcondition must use the result of this write in the
// immediately following statement. Accept a match whose arms yield counts.
fn write_result<'a>(node: Node<'a>, src: &str) -> Option<Node<'a>> {
    let mut expr = node;
    let method = text(node.child_by_field_name("function")?, src)
        .rsplit('.')
        .next()?;
    if matches!(method, "prepare" | "prepare_cached") {
        expr = expr.parent()?;
        if expr.kind() == "try_expression" {
            expr = expr.parent()?
        }
        if expr.kind() != "field_expression"
            || text(expr.child_by_field_name("field")?, src) != "execute"
        {
            return None;
        }
        expr = expr.parent()?;
    } else if method != "execute" {
        // query_row may return an arbitrary field, execute_batch returns no count.
        return None;
    }
    expr = expr.parent()?;
    if expr.kind() != "try_expression" {
        return None;
    }
    Some(expr)
}

fn row_check(node: Node, expr: Node, src: &str) -> Option<RowCheck> {
    let mut expr = expr;
    let mut parent = expr.parent()?;
    if parent.kind() == "block" && args(parent).last() == Some(&expr) {
        expr = parent;
        parent = expr.parent()?;
    }
    if parent.kind() == "match_arm" && parent.child_by_field_name("value") == Some(expr) {
        expr = parent.parent()?.parent()?;
        parent = expr.parent()?;
    }
    if parent.kind() != "let_declaration" || parent.child_by_field_name("value") != Some(expr) {
        return None;
    }
    let binding = identifier(parent.child_by_field_name("pattern")?, src)?;
    let mut check = parent.next_named_sibling()?;
    while check.is_extra() {
        check = check.next_named_sibling()?;
    }
    let a = node.start_position();
    let b = check.start_position();
    let branch = if check.kind() == "expression_statement" {
        check.named_child(0)?
    } else {
        check
    };
    let success_branch = branch
        .child_by_field_name("condition")
        .filter(|_| {
            branch.kind() == "if_expression" && branch.child_by_field_name("alternative").is_none()
        })
        .map(|c| text(c, src))
        .filter(|s| s.split_whitespace().collect::<String>() == format!("{binding}==1"))
        .map(str::to_owned);
    // A call anywhere inside the branch may be conditional or deferred.
    // Only a direct first statement with error propagation is a witness.
    let direct_call = success_branch.as_ref().and_then(|_| {
        let block = branch.child_by_field_name("consequence")?;
        let statement = args(block).into_iter().next()?;
        let expr = if statement.kind() == "expression_statement" {
            statement.named_child(0)?
        } else {
            statement
        };
        if expr.kind() != "try_expression" {
            return None;
        }
        let call = expr.named_child(0)?;
        let (_, name) = call_parts(call)?;
        let at = name.start_position();
        Some((at.row + 1, at.column + 1))
    });
    Some(RowCheck {
        direct_call,
        branch_end: success_branch.as_ref().map(|_| {
            let end = branch.end_position();
            (end.row + 1, end.column + 1)
        }),
        success_branch,
        write: (a.row + 1, a.column + 1),
        check: (b.row + 1, b.column + 1),
        binding,
    })
}

fn identifier(node: Node, src: &str) -> Option<String> {
    let s = text(node, src);
    (node.kind() == "identifier" && simple(s) && !memora_storage::sensitive(s)).then(|| s.into())
}

// Retain variable references per positional SQL argument, never the
// argument text. A wrapper such as encode(value) still references value.
fn sql_arguments(arg: Node, src: &str, values: &mut Vec<Option<String>>) -> Vec<Vec<String>> {
    let list = match arg.kind() {
        "array_expression" => arg,
        "macro_invocation"
            if arg
                .child_by_field_name("macro")
                .is_some_and(|m| text(m, src).rsplit("::").next() == Some("params")) =>
        {
            let Some(tree) = args(arg).into_iter().find(|n| n.kind() == "token_tree") else {
                return vec![];
            };
            tree
        }
        _ => return vec![],
    };
    let mut cursor = list.walk();
    let mut slots = vec![vec![]];
    // Keep exact paths separate from references in arbitrary expressions.
    // In particular f(key), key + 1 and "key" are not proof of row identity.
    let mut start = list.start_byte() + 1;
    for child in list.children(&mut cursor) {
        if matches!(child.kind(), "," | "]" | ")" | "}") {
            let raw = src[start..child.start_byte()].trim();
            let path = raw.strip_prefix('&').unwrap_or(raw).trim();
            values.push(
                (simple(path)
                    && !memora_storage::sensitive(path)
                    && path.split('.').all(|part| {
                        !part.is_empty()
                            && !part.as_bytes()[0].is_ascii_digit()
                            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    }))
                .then(|| path.to_owned()),
            );
            start = child.end_byte();
        }
        if child.kind() == "," {
            slots.push(vec![]);
            continue;
        }
        if !child.is_named() || child.is_extra() {
            continue;
        }
        let mut stack = vec![child];
        while let Some(n) = stack.pop() {
            if let Some(name) = identifier(n, src) {
                slots.last_mut().unwrap().push(name);
            } else if !matches!(
                n.kind(),
                "string_literal" | "raw_string_literal" | "closure_expression"
            ) {
                stack.extend(args(n));
            }
        }
    }
    slots
}

fn call_parts(node: Node) -> Option<(Node, Node)> {
    let mut f = node.child_by_field_name("function")?;
    while f.kind() == "generic_function" {
        f = f.child_by_field_name("function")?;
    }
    let name = f
        .child_by_field_name("field")
        .or_else(|| f.child_by_field_name("name"))
        .unwrap_or(f);
    Some((f, name))
}

fn binding(node: Node, src: &str, nested: bool) -> Option<Binding> {
    let (f, name) = call_parts(node)?;
    let site = name.start_position();
    let result = node
        .parent()
        .filter(|p| p.kind() == "try_expression")
        .and_then(|expr| {
            expr.parent().filter(|p| {
                p.kind() == "let_declaration" && p.child_by_field_name("value") == Some(expr)
            })
        })
        .and_then(|p| p.child_by_field_name("pattern"))
        .and_then(|p| identifier(p, src));
    let arguments = args(node.child_by_field_name("arguments")?);
    let mut sql_values = vec![];
    let sql_args = if text(name, src) == "execute"
        && arguments
            .first()
            .is_some_and(|n| literal(*n, src).is_some())
    {
        arguments
            .get(1)
            .map(|n| sql_arguments(*n, src, &mut sql_values))
            .unwrap_or_default()
    } else {
        vec![]
    };
    let literal_args = arguments
        .iter()
        .enumerate()
        .filter_map(|(i, n)| literal(*n, src).map(|_| i))
        .collect();
    let mut iterator = None;
    if !sql_args.is_empty() && nested {
        let mut cursor = node;
        while let Some(parent) = cursor.parent() {
            if matches!(parent.kind(), "function_item" | "closure_expression") {
                break;
            }
            if parent.kind() == "for_expression" {
                iterator = parent
                    .child_by_field_name("pattern")
                    .and_then(|n| identifier(n, src));
                break;
            }
            cursor = parent;
        }
    }
    let args = arguments
        .into_iter()
        .map(|a| {
            let value = if a.kind() == "reference_expression" {
                a.child_by_field_name("value")?
            } else {
                a
            };
            identifier(value, src).or_else(|| {
                let path = text(value, src);
                (value.kind() == "field_expression"
                    && simple(path)
                    && !memora_storage::sensitive(path))
                .then(|| path.to_owned())
            })
        })
        .collect();
    Some(Binding {
        result,
        sql_start: (!sql_args.is_empty()).then(|| {
            (
                node.start_position().row + 1,
                node.start_position().column + 1,
            )
        }),
        sql_args,
        sql_values,
        literal_args,
        iterator,
        receiver: f
            .child_by_field_name("value")
            .and_then(|n| identifier(n, src)),
        line: site.row + 1,
        col: site.column + 1,
        args,
        nested,
        conditions: if nested {
            conditions(node, src)
        } else {
            vec![]
        },
    })
}

pub(crate) fn collect(function: Node, src: &str, test: bool) -> (Vec<Fact>, Flow) {
    let mut flow = Flow::default();
    if !test && let Some(params) = function.child_by_field_name("parameters") {
        flow.public = args(function)
            .iter()
            .any(|n| n.kind() == "visibility_modifier");
        flow.params = args(params)
            .into_iter()
            .filter(|p| p.kind() != "self_parameter")
            .map(|p| identifier(p.child_by_field_name("pattern")?, src))
            .collect();
    }
    let mut names = flow
        .params
        .iter()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let mut facts = vec![];
    let Some(body) = function.child_by_field_name("body") else {
        return (facts, flow);
    };
    if body.has_error() {
        return (facts, flow);
    }
    let mut stack = vec![(body, false)];
    while let Some((node, nested)) = stack.pop() {
        if node.kind() == "function_item" || node.is_extra() {
            continue;
        }
        if !test {
            if node.kind() == "call_expression"
                && flow.sites.len() < 512
                && let Some(site) = binding(node, src, nested)
            {
                flow.sites.push(site);
            }
            if matches!(
                node.kind(),
                "let_declaration" | "let_condition" | "for_expression" | "assignment_expression"
            ) && let Some(id) = node
                .child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("left"))
                .and_then(|p| identifier(p, src))
                && (node.kind() == "assignment_expression" || !names.insert(id.clone()))
            {
                flow.shadowed.insert(id);
            }
        }
        let offset = facts.len();
        inspect(node, src, nested, test, &mut facts);
        if facts[offset..].iter().any(|f| f.kind == "write")
            && let Some(expr) = write_result(node, src)
        {
            if expr.parent().is_some_and(|p| {
                p.kind() == "expression_statement"
                    || (p.kind() == "let_declaration"
                        && p.child_by_field_name("pattern")
                            .is_some_and(|v| text(v, src) == "_"))
            }) {
                let site = node.start_position();
                flow.discarded.push((site.row + 1, site.column + 1));
            } else if let Some(check) = row_check(node, expr, src) {
                flow.row_checks.push(check);
            }
        }
        if nested && !test {
            for fact in &mut facts[offset..] {
                fact.conditions = conditions(node, src);
            }
        }
        if facts.len() >= 96 {
            break;
        }
        if node.kind() == "macro_invocation" {
            continue;
        }
        let conditional = nested
            || matches!(
                node.kind(),
                "if_expression"
                    | "match_expression"
                    | "closure_expression"
                    | "loop_expression"
                    | "while_expression"
                    | "for_expression"
                    | "async_block"
                    | "binary_expression"
            );
        let mut cursor = node.walk();
        let offset = stack.len();
        stack.extend(
            node.named_children(&mut cursor)
                .map(|child| (child, conditional)),
        );
        stack[offset..].reverse();
    }
    (facts, flow)
}
