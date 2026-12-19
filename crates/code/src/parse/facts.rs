//! Syntactic observations, scoped to an indexed function. Conditional sites
//! are marked, never lifted into unconditional preconditions.
use super::text;
use tree_sitter::Node;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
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
#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Flow {
    public: bool,
    params: Vec<Option<String>>,
    sites: Vec<Binding>,
    shadowed: std::collections::BTreeSet<String>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Binding {
    line: usize,
    col: usize,
    args: Vec<Option<String>>,
    nested: bool,
    conditions: Vec<String>,
}
fn identifier(node: Node, src: &str) -> Option<String> {
    let s = text(node, src);
    (node.kind() == "identifier" && simple(s) && !memora_storage::sensitive(s)).then(|| s.into())
}

fn binding(node: Node, src: &str, nested: bool) -> Option<Binding> {
    let mut f = node.child_by_field_name("function")?;
    while f.kind() == "generic_function" {
        f = f.child_by_field_name("function")?;
    }
    let name = f
        .child_by_field_name("field")
        .or_else(|| f.child_by_field_name("name"))
        .unwrap_or(f);
    let site = name.start_position();
    let args = args(node.child_by_field_name("arguments")?)
        .into_iter()
        .map(|a| {
            let value = if a.kind() == "reference_expression" {
                a.child_by_field_name("value")?
            } else {
                a
            };
            identifier(value, src)
        })
        .collect();
    Some(Binding {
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
