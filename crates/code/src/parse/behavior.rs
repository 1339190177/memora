//! Bounded syntax evidence, with source positions. This records co-occurrence,
//! not control-flow reachability. Never copy comments or literal payloads.
use super::{Family, Symbol, identifier_token, text};

use tree_sitter::Node;

// A bare abort can also be an application function. Require an explicit
// standard-library import in the enclosing block or module.
fn imports_abort(mut node: Node, src: &str) -> bool {
    while let Some(parent) = node.parent() {
        if matches!(parent.kind(), "block" | "declaration_list" | "source_file")
            && parent.named_children(&mut parent.walk()).any(|item| {
                item.kind() == "use_declaration"
                    && item.child_by_field_name("argument").is_some_and(|arg| {
                        text(arg, src).trim_start_matches("::") == "std::process::abort"
                    })
            })
        {
            return true;
        }
        if parent.kind() == "mod_item" {
            break;
        }
        node = parent;
    }
    false
}

// Record the immediate syntactic guard, including its column for one-line
// branches. A sibling, an alternative or a deferred callback is not the
// guarded body. Unknown grammars leave the association unproven.
fn enclosing_guard(mut node: Node<'_>) -> Option<tree_sitter::Point> {
    while let Some(parent) = node.parent() {
        if super::function_boundary(parent) {
            break;
        }
        if matches!(
            parent.kind(),
            "if_statement"
                | "if_expression"
                | "guard_statement"
                | "while_statement"
                | "while_expression"
        ) {
            let body = parent
                .child_by_field_name("consequence")
                .or_else(|| parent.child_by_field_name("body"))?;
            return (body == node).then(|| parent.start_position());
        }
        node = parent;
    }
    None
}

impl Symbol {
    pub(crate) fn observe_behavior(&mut self, family: Family, node: Node, src: &str) {
        if self.kind != "function" || self.behavior.len() >= 1024 {
            return;
        }
        let (event, target) = match node.kind() {
            "if_statement" | "if_expression" | "guard_statement" | "while_statement"
            | "while_expression" => ("guard", node.child_by_field_name("condition")),
            "raise_statement" | "throw_statement" | "throw_expression" => ("throw", Some(node)),
            "call" | "call_expression" | "method_invocation" | "macro_invocation" => {
                let callee = node
                    .child_by_field_name("function")
                    .or_else(|| node.child_by_field_name("name"))
                    .or_else(|| node.child_by_field_name("macro"))
                    // Some grammars expose the callee as an unnamed field.
                    .or_else(|| {
                        node.named_child(0).filter(|child| {
                            matches!(
                                child.kind(),
                                "identifier" | "simple_identifier" | "navigation_expression"
                            )
                        })
                    });
                // Use syntax for exceptions. Only recognize conventional
                // failure primitives in the languages that define them.
                let event = match (family, callee.map(|n| text(n, src))) {
                    (Family::Go, Some("panic")) | (Family::Rust, Some("Err")) => "throw",
                    (Family::Rust, Some("std::process::abort" | "::std::process::abort")) => {
                        "throw"
                    }
                    (Family::Rust, Some("abort")) if imports_abort(node, src) => "throw",
                    (Family::Rust, Some("panic")) if node.kind() == "macro_invocation" => "throw",
                    _ => "call",
                };
                (event, callee)
            }
            _ => return,
        };
        let Some(root) = target else { return };
        let mut names = String::new();
        let mut cursor = root.walk();
        for _ in 0..64 {
            let part = cursor.node();
            if identifier_token(part.kind()) || matches!(part.kind(), "name" | "simple_identifier")
            {
                let name = text(part, src);
                if name.len() <= 64 && !name.is_empty() {
                    names.push(' ');
                    names.push_str(name);
                }
            }
            if names.len() >= 128 {
                break;
            }
            // A nested call in the receiver gets its own event in the outer walk.
            if !part.kind().contains("string")
                && !part.kind().contains("comment")
                && !matches!(
                    part.kind(),
                    "arguments" | "argument_list" | "lambda" | "arrow_function"
                )
                && cursor.goto_first_child()
            {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break;
                }
            }
            if cursor.node() == root {
                break;
            }
        }
        if !names.is_empty() {
            // Chained calls share a start, but inner calls finish first.
            let pos = if event == "call" {
                node.end_position()
            } else {
                node.start_position()
            };
            let mut entry = format!("{}:{}", pos.row + 1, pos.column + 1);
            if event == "throw"
                && let Some(at) = enclosing_guard(node)
            {
                entry.push_str(&format!("@{}:{}", at.row + 1, at.column + 1));
            }
            entry.push_str(&format!(" {event}{names}\n"));
            if self.behavior.len() + entry.len() <= 1024 {
                self.behavior.push_str(&entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    #[test]
    fn rust_abort_requires_standard_library_evidence() {
        for (src, event) in [
            ("fn run(){ std::process::abort(); }", " throw "),
            ("use std::process::abort; fn run(){ abort(); }", " throw "),
            ("fn abort(){} fn run(){ abort(); }", " call "),
        ] {
            let (syms, _, _) = crate::parse::extract_path(Path::new("a.rs"), src).unwrap();
            let summary = &syms.iter().find(|s| s.name == "run").unwrap().behavior;
            assert!(summary.contains(event), "{src} {summary}");
        }
    }

    #[test]
    fn ordinary_call_names_do_not_imply_exceptions() {
        let src = "function run() { reject(); fail(); abort(); Err(); panic(); }";
        let (syms, _, _) = crate::parse::extract_path(Path::new("a.ts"), src).unwrap();
        let summary = &syms.iter().find(|s| s.name == "run").unwrap().behavior;
        assert_eq!(summary.matches(" call ").count(), 5);
        assert!(!summary.contains(" throw "));
    }

    #[test]
    fn shared_walker_records_conditions_and_calls() {
        for (path, src) in [
            (
                "a.ts",
                "function check(user: User) { if (user.locked) throw new Denied('secret'); save(user); }",
            ),
            (
                "a.rs",
                "fn check(user: User) { if user.locked { return Err(Denied); } save(user); }",
            ),
            (
                "a.go",
                "package app\nfunc check(user User) { if user.locked { panic(\"secret\") }; save(user) }",
            ),
            (
                "a.py",
                "def check(user):\n    if user.locked: raise Denied('secret')\n    save(user)",
            ),
        ] {
            let (syms, _, _) = crate::parse::extract_path(Path::new(path), src).unwrap();
            let summary = &syms.iter().find(|s| s.name == "check").unwrap().behavior;
            assert!(
                summary.contains("guard user locked") && summary.contains("call save"),
                "{path} {summary}"
            );
            let guard = summary
                .lines()
                .find_map(|line| line.split_once(" guard ").map(|v| v.0))
                .unwrap();
            assert!(
                summary.contains(&format!("@{guard} throw ")),
                "{path} {summary}"
            );
            assert!(!summary.contains("secret"));
        }
    }
}
