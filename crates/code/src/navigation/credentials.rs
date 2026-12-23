//! Only a parsed call argument can establish that an assignment-looking
//! marker forwards a reference. Queries, arbitrary text and paths stay strict.
use tree_sitter::Node;

fn reference(mut node: Node<'_>) -> bool {
    loop {
        let field = match node.kind() {
            "identifier" | "none" => return true,
            "attribute" => "object",
            "subscript"
                if node.named_child_count() == 2
                    && node
                        .child_by_field_name("subscript")
                        .is_some_and(|n| n.kind() == "integer") =>
            {
                "value"
            }
            _ => return false,
        };
        let Some(base) = node.child_by_field_name(field) else {
            return false;
        };
        node = base;
    }
}

fn forwarding(node: Node<'_>, offset: usize) -> bool {
    if node.kind() == "keyword_argument"
        && node.start_byte() == offset
        && node.parent().is_some_and(|p| p.kind() == "argument_list")
    {
        return node.child_by_field_name("value").is_some_and(reference);
    }
    // Tuple unpacking can forward references too. Reject unmatched patterns,
    // computed values, starred assignments and literals in either slot.
    if node.kind() != "assignment" {
        return false;
    }
    let (Some(lhs), Some(rhs)) = (
        node.child_by_field_name("left"),
        node.child_by_field_name("right"),
    ) else {
        return false;
    };
    if lhs.kind() != "pattern_list"
        || rhs.kind() != "expression_list"
        || lhs.named_child_count() != rhs.named_child_count()
    {
        return false;
    }
    let mut cursor = lhs.walk();
    let mut values = rhs.walk();
    lhs.named_children(&mut cursor)
        .all(|n| n.kind() == "identifier")
        && rhs.named_children(&mut values).all(reference)
}

pub(super) fn safe_python(src: &str) -> bool {
    let mut parser = tree_sitter::Parser::new();
    let mut tree = None;
    let lower = src.to_ascii_lowercase();
    // Inspect every occurrence, including assignments with whitespace. A
    // literal, comment, parse error or unrelated secret vetoes the file.
    let mut checked = lower.clone();
    for key in memora_storage::CREDENTIAL_KEYS {
        for (offset, _) in lower.match_indices(key) {
            let rest = &lower[offset + key.len()..];
            let trimmed = rest.trim_start_matches([' ', '\t']);
            if !trimmed.starts_with('=') || trimmed.starts_with("==") {
                continue;
            }
            if tree.is_none() {
                if parser
                    .set_language(&tree_sitter_python::LANGUAGE.into())
                    .is_err()
                {
                    return false;
                }
                tree = parser.parse(src, None);
            }
            let Some(root) = tree
                .as_ref()
                .map(|t| t.root_node())
                .filter(|r| !r.has_error())
            else {
                return false;
            };
            let eq = src.len() - trimmed.len();
            let Some(arg) = root.named_descendant_for_byte_range(offset, eq + 1) else {
                return false;
            };
            if !forwarding(arg, offset) {
                return false;
            }
            // Mask only this operator in the detector input, never a value.
            checked.replace_range(eq..eq + 1, " ");
        }
    }
    !memora_storage::sensitive(&checked)
}
