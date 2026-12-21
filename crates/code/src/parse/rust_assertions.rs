//! Rust macro arguments are token trees. Parse the operands in their original
//! lexical scope so receiver inference can reuse parameters and preceding lets.
use super::{Node, Parser, Symbol, called, http, text, types};

#[derive(Default)]
pub(super) struct Assertions {
    sites: Vec<Invocation>,
}

struct Invocation {
    range: std::ops::Range<usize>,
    bang: usize,
    owner: usize,
    arity: usize,
}

impl Assertions {
    pub(super) fn observe(&mut self, node: Node<'_>, src: &str, owner: usize) {
        if self.sites.len() >= 1024 || node.byte_range().len() > 8192 || src.len() > 2 * 1024 * 1024
        {
            return;
        }
        let Some(name) = node.child_by_field_name("macro") else {
            return;
        };
        let raw = text(name, src);
        let short = raw
            .strip_prefix("std::")
            .or_else(|| raw.strip_prefix("core::"))
            .unwrap_or(raw);
        let arity = match short {
            "assert" | "debug_assert" => 1,
            "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => 2,
            _ => return,
        };
        let mut cursor = node.walk();
        let Some(bang) = node.children(&mut cursor).find(|c| c.kind() == "!") else {
            return;
        };
        self.sites.push(Invocation {
            range: node.byte_range(),
            bang: bang.start_byte(),
            owner,
            arity,
        });
    }

    pub(super) fn attach(
        self,
        parser: &mut Parser,
        src: &str,
        symbols: &mut [Symbol],
        semantic: Option<&(types::Types, http::Server)>,
    ) {
        if self.sites.is_empty() {
            return;
        }
        // One additional parse per file. Never execute a macro or store its
        // arguments. Whitespace substitution keeps all byte offsets stable.
        let mut bytes = src.as_bytes().to_vec();
        for site in &self.sites {
            bytes[site.bang] = b' ';
            normalize_delimiters(&mut bytes, site.bang, site.range.end);
        }
        let Some(tree) = parser.parse(bytes, None) else {
            return;
        };
        for Invocation {
            range,
            owner,
            arity,
            ..
        } in self.sites
        {
            let Some(call) = tree
                .root_node()
                .named_descendant_for_byte_range(range.start, range.end)
            else {
                continue;
            };
            if call.kind() != "call_expression" || call.byte_range() != range || call.has_error() {
                continue;
            }
            let Some(args) = call.child_by_field_name("arguments") else {
                continue;
            };
            let mut cursor = args.walk();
            let mut stack = args
                .named_children(&mut cursor)
                .filter(|n| !n.is_extra())
                .take(arity)
                .collect::<Vec<_>>();
            if stack.len() != arity {
                continue;
            }
            let symbol = &mut symbols[owner];
            for _ in 0..256 {
                let Some(node) = stack.pop() else { break };
                if symbol.calls.len() >= 1024 {
                    break;
                }
                match node.kind() {
                    "macro_invocation" | "closure_expression" | "function_item" | "async_block" => {
                        continue;
                    }
                    "call_expression" => {
                        if let Some(site) = called(node, src, semantic, &symbol.qualified) {
                            match super::call_relation(node) {
                                "ASYNC_CALLS" if symbol.async_calls.len() < 1024 => {
                                    symbol.async_calls.insert(site);
                                }
                                _ if symbol.calls.len() < 1024 => {
                                    symbol.calls.insert(site);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                let mut cursor = node.walk();
                stack.extend(
                    node.named_children(&mut cursor)
                        .take(256 - stack.len().min(256)),
                );
            }
        }
    }
}

fn normalize_delimiters(bytes: &mut [u8], bang: usize, end: usize) {
    let mut open = bang + 1;
    while open < end && bytes[open].is_ascii_whitespace() {
        open += 1;
    }
    if open >= end || end == 0 || end > bytes.len() {
        return;
    }
    let close = end - 1;
    match (bytes[open], bytes[close]) {
        (b'[', b']') => {
            bytes[open] = b'(';
            bytes[close] = b')';
        }
        (b'{', b'}') => {
            bytes[open] = b'(';
            bytes[close] = b')';
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    fn extracted(src: &str) -> super::super::Extracted {
        super::super::extract_path_with(
            std::path::Path::new("test.rs"),
            src,
            super::super::ExtractMode::Index,
        )
        .unwrap()
    }

    fn sites(src: &str) -> Vec<crate::graph::Site> {
        extracted(src)
            .symbols
            .into_iter()
            .flat_map(|s| s.calls)
            .collect()
    }

    fn async_sites(src: &str) -> Vec<crate::graph::Site> {
        extracted(src)
            .symbols
            .into_iter()
            .flat_map(|s| s.async_calls)
            .collect()
    }

    #[test]
    fn operands_keep_scope_coordinates_and_skip_messages() {
        let src = "fn check(c: &Client) {\n    assert_eq!(\n        c.send(中文()).ok(),\n        expected(), \"{}\", diagnostic());\n}";
        let calls = sites(src);
        let find = |name: &str| calls.iter().find(|s| s.name == name).unwrap();
        assert_eq!(find("assert_eq").line, 2);
        assert_eq!((find("send").line, find("send").col), (3, 11));
        assert_eq!(find("send").receiver, "c");
        assert_eq!(find("send").inferred_type.as_deref(), Some("Client"));
        assert_eq!(
            find("ok").col,
            src.lines().nth(2).unwrap().find("ok").unwrap() + 1
        );
        assert_eq!(find("expected").line, 4);
        assert!(!calls.iter().any(|s| s.name == "diagnostic"));
    }

    #[test]
    fn ignores_unrelated_tokens_and_does_not_merge_duplicate_calls() {
        let calls = sites(
            r#"fn demo(){
            // assert!(fake());
            log!(fake());
            custom::assert!(fake());
            debug_assert!(!check() && check(), "fake()");
            assert_ne!(/* a */ left(), right(), "{}", fake());
        }"#,
        );
        assert_eq!(calls.iter().filter(|s| s.name == "check").count(), 2);
        assert!(calls.iter().any(|s| s.name == "left"));
        assert!(calls.iter().any(|s| s.name == "right"));
        assert!(!calls.iter().any(|s| s.name == "fake"));
    }

    #[test]
    fn bracket_and_brace_delimiters_keep_operand_calls() {
        for src in [
            "fn demo(){ assert![check()]; }",
            "fn demo(){ assert!{check()}; }",
            "fn demo(){ debug_assert_eq![left(), right()]; }",
            "fn demo(){ std::assert!{check()}; }",
        ] {
            let calls = sites(src);
            assert!(
                calls.iter().any(|s| s.name == "check" || s.name == "left"),
                "{src}: {calls:?}"
            );
        }
        let eq = sites("fn demo(){ debug_assert_eq![left(), right()]; }");
        assert!(eq.iter().any(|s| s.name == "left"));
        assert!(eq.iter().any(|s| s.name == "right"));
    }

    #[test]
    fn awaited_assertion_operands_are_async_calls() {
        let src = "async fn probe() { assert!(check().await); }";
        let calls = sites(src);
        let awaited = async_sites(src);
        assert!(
            !calls.iter().any(|s| s.name == "check"),
            "awaited operand stayed on CALLS: {calls:?}"
        );
        assert!(
            awaited.iter().any(|s| s.name == "check"),
            "missing ASYNC_CALLS edge: {awaited:?}"
        );
    }
}
