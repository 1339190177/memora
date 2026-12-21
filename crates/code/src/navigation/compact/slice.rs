//! Query-time def-use hints for a few selected symbols. Only simple, unique
//! local bindings cross a positional call. Never persist inferred edges.
use super::*;
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Body {
    params: Vec<Option<String>>,
    writes: HashMap<String, Vec<usize>>,
    reads: HashMap<String, BTreeSet<usize>>,
    calls: Vec<(usize, String, Vec<Option<String>>)>,
    returns: BTreeSet<usize>,
}

fn name(n: Node<'_>, src: &str) -> Option<String> {
    let id = match n.kind() {
        "identifier" => n,
        "parameter" | "required_parameter" | "optional_parameter" => n
            .child_by_field_name("pattern")
            .or_else(|| n.child_by_field_name("name"))?,
        _ => return None,
    };
    if id.kind() != "identifier" {
        return None;
    }
    let text = id.utf8_text(src.as_bytes()).ok()?;
    (text.len() <= 96).then(|| text.to_owned())
}
fn positional(n: Node<'_>, src: &str) -> Vec<Option<String>> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|n| !n.is_extra() && n.kind() != "self_parameter")
        .take(24)
        .map(|n| name(n, src))
        .collect()
}

impl Body {
    pub(super) fn read(path: &Path, lines: &[String]) -> Self {
        if lines.len() > 256 || lines.iter().map(String::len).sum::<usize>() > 16384 {
            return Self::default();
        }
        let Some(grammar) = crate::parse::grammar(path) else {
            return Self::default();
        };
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&grammar).is_err() {
            return Self::default();
        }
        let source = lines.join("\n");
        let Some(tree) = parser.parse(&source, None) else {
            return Self::default();
        };
        let mut out = Self::default();
        let mut stack = vec![tree.root_node()];
        let mut entered = false;
        while let Some(n) = stack.pop() {
            let line = n.start_position().row;
            if line >= lines.len() || n.is_extra() {
                continue;
            }
            match n.kind() {
                "function_item"
                | "function_definition"
                | "function_declaration"
                | "method_definition"
                | "method_declaration"
                | "arrow_function"
                | "function_expression" => {
                    if entered {
                        continue;
                    }
                    entered = true;
                    if let Some(p) = n.child_by_field_name("parameters") {
                        out.params = positional(p, &source);
                        if out
                            .params
                            .first()
                            .and_then(|s| s.as_deref())
                            .is_some_and(|s| s == "self" || s == "cls")
                        {
                            out.params.remove(0);
                        }
                    }
                    if let Some(body) = n.child_by_field_name("body") {
                        stack.push(body)
                    }
                    continue;
                }
                "lambda" | "closure_expression" | "class_definition" | "string"
                | "string_literal" => continue,
                "return_statement" | "return_expression" => {
                    out.returns.insert(line);
                }
                "assignment"
                | "assignment_expression"
                | "augmented_assignment"
                | "variable_declarator"
                | "let_declaration"
                | "short_var_declaration" => {
                    if let Some(lhs) = n
                        .child_by_field_name("left")
                        .or_else(|| n.child_by_field_name("pattern"))
                        .or_else(|| n.child_by_field_name("name"))
                        && let Some(id) = name(lhs, &source)
                    {
                        out.writes.entry(id).or_default().push(line);
                    }
                }
                "call" | "call_expression" => {
                    if let (Some(f), Some(a)) = (
                        n.child_by_field_name("function"),
                        n.child_by_field_name("arguments"),
                    ) {
                        let f = f
                            .child_by_field_name("field")
                            .or_else(|| f.child_by_field_name("attribute"))
                            .or_else(|| f.child_by_field_name("property"))
                            .unwrap_or(f);
                        if let Ok(text) = f.utf8_text(source.as_bytes())
                            && text.len() <= 96
                        {
                            out.calls.push((
                                f.start_position().row,
                                text.into(),
                                positional(a, &source),
                            ));
                        }
                    }
                }
                "identifier" => {
                    if let Some(id) = name(n, &source) {
                        out.reads.entry(id).or_default().insert(line);
                    }
                }
                _ => {}
            }
            let mut cursor = n.walk();
            let base = stack.len();
            stack.extend(n.named_children(&mut cursor));
            stack[base..].reverse();
        }
        out
    }

    pub(super) fn through(
        &self,
        line: usize,
        target: &str,
        callee: &Self,
    ) -> (BTreeSet<usize>, BTreeSet<usize>) {
        let mut caller = BTreeSet::new();
        let mut body = callee
            .returns
            .iter()
            .copied()
            .take(3)
            .collect::<BTreeSet<_>>();
        let mut sites = self
            .calls
            .iter()
            .filter(|(n, s, _)| *n == line && s == target);
        let Some((_, _, args)) = sites.next() else {
            return (caller, body);
        };
        if sites.next().is_some() {
            return (caller, body);
        }
        for (arg, param) in args.iter().zip(&callee.params) {
            let (Some(arg), Some(param)) = (arg, param) else {
                continue;
            };
            if let Some([definition]) = self.writes.get(arg).map(Vec::as_slice)
                && *definition < line
            {
                caller.insert(*definition);
            }
            if !callee.writes.contains_key(param)
                && let Some(lines) = callee.reads.get(param)
            {
                body.extend(lines.iter().take(3));
            }
        }
        for (id, writes) in &self.writes {
            if writes.as_slice() == [line]
                && let Some(lines) = self.reads.get(id)
            {
                caller.extend(lines.range(line + 1..).take(3));
            }
        }
        (caller, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn body(src: &str) -> Body {
        Body::read(
            Path::new("a.py"),
            &src.lines().map(String::from).collect::<Vec<_>>(),
        )
    }
    #[test]
    fn positional_parameters_and_result_consumers_skip_nested_functions() {
        let caller = body(
            "def public(req):\n    key = req.key\n    value = lookup(key)\n    def inner():\n        return value\n    return wrap(value)",
        );
        let callee =
            body("def lookup(name):\n    normalized = clean(name)\n    return fetch(normalized)");
        let (a, b) = caller.through(2, "lookup", &callee);
        assert_eq!(a, BTreeSet::from([1, 5]));
        assert_eq!(b, BTreeSet::from([1, 2]));
    }
    #[test]
    fn ambiguous_binding_is_not_followed() {
        let caller = body("def public():\n    a = read()\n    a = lookup(a)\n    return a");
        assert!(
            caller
                .through(2, "lookup", &body("def lookup(x):\n    return x"))
                .0
                .is_empty()
        );
    }
}
