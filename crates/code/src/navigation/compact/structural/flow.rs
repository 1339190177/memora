//! Local, conservative statement edges. A write becomes visible only after
//! visiting its RHS. Scopes, receiver paths and files never share a name map.
use super::*;
use tree_sitter::Node;

#[derive(Default)]
struct Dependencies<'a> {
    scopes: Vec<HashMap<&'a str, usize>>,
    edges: BTreeSet<(usize, usize)>,
}

fn member(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "attribute"
            | "field_expression"
            | "member_expression"
            | "selector_expression"
            | "field_access"
            | "member_access_expression"
    )
}

fn key<'a>(node: Node<'_>, src: &'a str) -> Option<&'a str> {
    if !member(node) && node.kind() != "identifier" {
        return None;
    }
    let text = src.get(node.byte_range())?;
    (text.len() <= 128
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || "._".contains(c)))
    .then_some(text)
}

impl<'a> Dependencies<'a> {
    fn visit(&mut self, n: Node<'_>, src: &'a str, control: Option<usize>, depth: usize) {
        if depth >= 96
            || n.is_extra()
            || n.is_error()
            || n.kind().contains("string")
            || n.kind().contains("comment")
            || self.edges.len() >= 32768
        {
            return;
        }
        let line = n.start_position().row + 1;
        let function = crate::parse::function_boundary(n);
        let scope =
            function || matches!(n.kind(), "block" | "statement_block" | "compound_statement");
        let outer = function.then(|| std::mem::take(&mut self.scopes));
        if scope {
            self.scopes.push(HashMap::new());
        }
        let control = if function { None } else { control };
        if let Some(from) = control
            && from != line
        {
            self.edges.insert((from, line));
        }
        let branch = n.child_by_field_name("condition").is_some()
            || matches!(
                n.kind(),
                "for_statement"
                    | "for_expression"
                    | "for_in_statement"
                    | "match_expression"
                    | "switch_statement"
            );
        let lhs = match n.kind() {
            "assignment"
            | "assignment_expression"
            | "augmented_assignment"
            | "compound_assignment_expr"
            | "assignment_statement"
            | "short_var_declaration"
            | "let_declaration"
            | "variable_declarator"
            | "init_declarator" => n
                .child_by_field_name("left")
                .or_else(|| n.child_by_field_name("pattern"))
                .or_else(|| n.child_by_field_name("name"))
                .or_else(|| n.child_by_field_name("declarator")),
            _ => None,
        };
        if let Some(name) = key(n, src)
            && let Some(&from) = self.scopes.iter().rev().find_map(|s| s.get(name))
            && from != line
        {
            self.edges.insert((from, line));
        }
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            if Some(child) == lhs
                && !matches!(
                    n.kind(),
                    "augmented_assignment" | "compound_assignment_expr"
                )
            {
                continue;
            }
            self.visit(
                child,
                src,
                if branch { Some(line) } else { control },
                depth + 1,
            );
        }
        if let Some(name) = lhs.and_then(|l| {
            // Go wraps even a single assignment target in an expression list.
            if l.kind() == "expression_list" && l.named_child_count() == 1 {
                key(l.named_child(0)?, src)
            } else {
                key(l, src)
            }
        }) && let Some(local) = self.scopes.last_mut()
        {
            local.insert(name, line);
        }
        if scope {
            self.scopes.pop();
        }
        if let Some(outer) = outer {
            self.scopes = outer;
        }
    }
}

pub(super) fn dependencies(root: Node<'_>, src: &str) -> Vec<(usize, usize)> {
    let mut deps = Dependencies::default();
    deps.scopes.push(HashMap::new());
    deps.visit(root, src, None, 0);
    deps.edges.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binds_reads_and_guards_without_crossing_receivers_or_functions() {
        let src = "def a():\n    x = make()\n    if x:\n        sink(x)\n    a.flag = x\n    take(b.flag)\n    take(a.flag)\n    # x\n    log('x')\ndef b():\n    take(x)";
        let mut p = tree_sitter::Parser::new();
        p.set_language(&crate::parse::grammar(Path::new("a.py")).unwrap())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let edges = dependencies(tree.root_node(), src);
        assert_eq!(edges, [(2, 3), (2, 4), (2, 5), (3, 4), (5, 7)]);
    }
}
