//! Offline Rust evidence probe. Reads one source file on stdin, never opens paths.
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{collections::BTreeMap, io::Read};
use tree_sitter::{Node, Parser};

#[derive(Default, Serialize)]
struct Hints {
    syntax: BTreeMap<usize, Vec<String>>,
    bindings: BTreeMap<usize, BTreeMap<String, usize>>,
}

fn line(n: Node<'_>) -> usize {
    n.start_position().row + 1
}

fn text<'a>(s: &'a str, n: Node<'_>) -> &'a str {
    &s[n.byte_range()]
}

fn atom<'a>(s: &'a str, n: Node<'_>) -> Option<&'a str> {
    match n.kind() {
        "field_expression" => atom(s, n.child_by_field_name("field")?),
        "scoped_identifier" => atom(s, n.child_by_field_name("name")?),
        "reference_expression" | "parenthesized_expression" => atom(s, n.named_child(0)?),
        "identifier" | "field_identifier" | "self" | "integer_literal" | "boolean_literal"
        | "string_literal"
            if n.end_position().row == n.start_position().row && n.byte_range().len() <= 64 =>
        {
            Some(text(s, n))
        }
        _ => None,
    }
}

fn walk<'a>(node: Node<'a>, visit: &mut impl FnMut(Node<'a>)) {
    visit(node);
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        walk(child, visit);
    }
}

// Only simple immutable bindings from the same block. Stop at unknown
// patterns instead of guessing through shadowing, closures or loop bodies.
fn binding(s: &str, id: Node<'_>) -> Option<usize> {
    let name = text(s, id);
    let mut stmt = id;
    while stmt.parent()?.kind() != "block" {
        let parent = stmt.parent()?;
        if matches!(
            parent.kind(),
            "closure_expression"
                | "match_arm"
                | "let_condition"
                | "function_item"
                | "for_expression"
                | "macro_invocation"
        ) {
            return None;
        }
        if parent.kind() == "let_declaration" && parent.child_by_field_name("pattern") == Some(stmt)
        {
            return None;
        }
        stmt = parent;
    }
    let mut prev = stmt.prev_named_sibling();
    while let Some(decl) = prev {
        if decl.kind() == "let_declaration" {
            let pat = decl.child_by_field_name("pattern")?;
            if pat.kind() != "identifier" {
                return None;
            }
            if text(s, pat) == name {
                let mut cursor = decl.walk();
                let mutable = decl
                    .named_children(&mut cursor)
                    .any(|n| n.kind() == "mutable_specifier");
                return (!mutable && decl.child_by_field_name("value").is_some())
                    .then(|| line(pat));
            }
        }
        prev = decl.prev_named_sibling();
    }
    let func = stmt.parent()?.parent()?;
    if func.kind() != "function_item" {
        return None;
    }
    let params = func.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    for param in params.named_children(&mut cursor) {
        if let Some(pat) = param.child_by_field_name("pattern")
            && pat.kind() == "identifier"
            && text(s, pat) == name
            && !text(s, param).starts_with("mut ")
        {
            return Some(line(pat));
        }
    }
    None
}

impl Hints {
    fn collect(&mut self, s: &str, n: Node<'_>) {
        let row = line(n);
        let mut emit = |tag: &str, value: &str| {
            let item = format!("{tag}={value}");
            let hints = self.syntax.entry(row).or_default();
            if !hints.contains(&item) {
                hints.push(item)
            }
        };
        match n.kind() {
            "assignment_expression" | "field_initializer" | "let_declaration" => {
                let (left, right, role) = match n.kind() {
                    "assignment_expression" => ("left", "right", "write"),
                    "field_initializer" => ("field", "value", "init"),
                    _ => ("pattern", "value", "bind"),
                };
                if let Some(target) = n.child_by_field_name(left).and_then(|t| atom(s, t)) {
                    emit(role, target);
                }
                if let Some(rhs) = n.child_by_field_name(right)
                    && line(rhs) == row
                    && let Some(v) = atom(s, rhs)
                {
                    emit("value", v)
                }
            }
            "call_expression" => {
                let Some(fun) = n.child_by_field_name("function") else {
                    return;
                };
                let method = fun.child_by_field_name("field").unwrap_or(fun);
                // A chained expression can start many lines before its method.
                if line(method) != row {
                    return;
                }
                if let Some(r) = fun.child_by_field_name("value").and_then(|v| atom(s, v)) {
                    emit("receiver", r);
                }
                if let Some(name) = atom(s, method) {
                    emit("call", name)
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    let mut cursor = args.walk();
                    for (i, arg) in args.named_children(&mut cursor).enumerate().take(4) {
                        if line(arg) == row
                            && let Some(v) = atom(s, arg)
                        {
                            emit(&format!("arg{}", i + 1), v)
                        }
                    }
                }
            }
            "identifier" => {
                if let Some(def) = binding(s, n)
                    && def < row
                {
                    self.bindings
                        .entry(row)
                        .or_default()
                        .insert(text(s, n).into(), def);
                }
            }
            _ => {}
        }
    }
}

fn analyze(s: &str) -> Result<Hints> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into())?;
    let tree = parser.parse(s, None).unwrap();
    let mut input = s.as_bytes().to_vec();
    // Parse assertion arguments as ordinary expressions. Only replace the
    // bang of AST-confirmed assertion macros, retaining every byte offset.
    walk(tree.root_node(), &mut |n| {
        if n.kind() == "macro_invocation"
            && let Some(m) = n.child_by_field_name("macro")
            && matches!(
                text(s, m),
                "assert" | "assert_eq" | "assert_ne" | "debug_assert"
            )
            && s[m.end_byte()..].starts_with("!(")
        {
            input[m.end_byte()] = b' ';
        }
    });
    let tree = parser.parse(input, None).unwrap();
    ensure!(
        !tree.root_node().has_error(),
        "unsupported or malformed Rust syntax"
    );
    let mut result = Hints::default();
    walk(tree.root_node(), &mut |n| result.collect(s, n));
    Ok(result)
}

fn main() -> Result<()> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    println!("{}", serde_json::to_string(&analyze(&s)?)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_write_target_and_value_from_calls() {
        let h =
            analyze("fn set(yes: bool) {\n  opts.enabled = yes;\n  opts.enable(yes, false);\n}")
                .unwrap();
        assert_eq!(h.syntax[&2], ["write=enabled", "value=yes"]);
        assert_eq!(
            h.syntax[&3],
            ["receiver=opts", "call=enable", "arg1=yes", "arg2=false"]
        );
        assert_eq!(h.bindings[&2]["yes"], 1);
        assert_eq!(h.bindings[&3]["yes"], 1);
    }

    #[test]
    fn recognizes_assertions_without_rewriting_comments_or_strings() {
        let h = analyze("fn check() {\n// assert!(bad())\nlet 名 = \"assert!(bad())\";\nassert_eq!(名.len(), 7);\n}").unwrap();
        assert!(!h.syntax.contains_key(&2));
        assert_eq!(h.syntax[&3], ["bind=名", "value=\"assert!(bad())\""]);
        assert_eq!(
            h.syntax[&4],
            ["call=assert_eq", "arg2=7", "receiver=名", "call=len"]
        );
        assert_eq!(h.bindings[&4]["名"], 3);
    }

    #[test]
    fn uses_nearest_immutable_binding_and_skips_ambiguous_scopes() {
        let h =
            analyze("fn f(x: bool) {\nlet x = !x;\nf(x);\nlet mut x = false;\nf(x);\n}").unwrap();
        assert_eq!(h.bindings[&2]["x"], 1);
        assert_eq!(h.bindings[&3]["x"], 2);
        assert!(!h.bindings.contains_key(&5));
        for body in [
            "let (x,_) = pair;\nf(x);",
            "let _ = || f(x);",
            "for x in xs { f(x); }",
            "{ f(x); }",
        ] {
            let h = analyze(&format!("fn f(x: bool) {{\n{body}\n}}")).unwrap();
            assert!(h.bindings.is_empty(), "{body}");
        }
    }

    #[test]
    fn rejects_broken_source_and_omits_multiline_arguments() {
        assert!(analyze("fn {").is_err());
        let h = analyze("fn f() {\n  receiver.apply(\n    other);\n}").unwrap();
        assert_eq!(h.syntax[&2], ["receiver=receiver", "call=apply"]);
    }
}
