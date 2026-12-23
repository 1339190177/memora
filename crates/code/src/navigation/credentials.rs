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
        // A credential marker can be the suffix of a longer parameter.
        // Only the parsed keyword name may contain the matched offset.
        && node.child_by_field_name("name").is_some_and(|name| name.byte_range().contains(&offset))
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

fn quoted_key(rest: &str) -> bool {
    rest.starts_with(['\'', '"'])
        && rest
            .trim_start_matches(['\'', '"'])
            .trim_start()
            .starts_with(':')
}

/// The source reader checks only dictionary entries. Other bindings
/// remain subject to the stricter evidence admission policy below.
pub(super) fn safe_mapping(src: &str) -> bool {
    // Adjacent literals may form a key even when no fragment contains
    // the whole marker. Use key syntax for the cheap prefilter.
    if !src
        .match_indices(':')
        .any(|(i, _)| src[..i].trim_end().ends_with(['\'', '"']))
    {
        return true;
    }
    let lower = src.to_ascii_lowercase();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .is_ok()
        && parser.parse(src, None).is_some_and(|tree| {
            !tree.root_node().has_error() && safe_bindings(tree.root_node(), &lower, true)
        })
}

fn credential_target(node: Node<'_>, lower: &str) -> bool {
    let marker = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| {
                memora_storage::CREDENTIAL_KEYS
                    .iter()
                    .any(|k| word.ends_with(k))
            })
    };
    if node.kind() != "concatenated_string" {
        return marker(&lower[node.byte_range()]);
    }
    let mut joined = String::new();
    for part in node
        .named_children(&mut node.walk())
        .filter(|p| p.kind() == "string")
    {
        for child in part.named_children(&mut part.walk()) {
            match child.kind() {
                // The raw fragments do not establish the value of this
                // key. Require a reference-valued entry in that case.
                "interpolation" => return true,
                "string_content" if child.named_child_count() != 0 => return true,
                "string_content" => joined.push_str(&lower[child.byte_range()]),
                _ => {}
            }
        }
    }
    marker(&joined)
}

// A type annotation or destructuring can separate the target from '='.
// Inspect all binding targets before accepting a forwarding call.
fn safe_bindings(root: Node<'_>, lower: &str, mappings_only: bool) -> bool {
    let mut nodes = vec![root];
    while let Some(n) = nodes.pop() {
        let pair = match n.kind() {
            "pair"
                if n.child_by_field_name("key")
                    .is_some_and(|k| matches!(k.kind(), "string" | "concatenated_string")) =>
            {
                Some(("key", "value"))
            }
            _ if mappings_only => None,
            "assignment" | "augmented_assignment" => Some(("left", "right")),
            "typed_default_parameter" | "default_parameter" | "named_expression" => {
                Some(("name", "value"))
            }
            _ => None,
        };
        if let Some((target, value)) = pair
            && let Some(lhs) = n.child_by_field_name(target)
            && let Some(rhs) = n.child_by_field_name(value)
            && credential_target(lhs, lower)
            && !reference(rhs)
            && !forwarding(n, lhs.start_byte())
        {
            return false;
        }
        nodes.extend(
            n.named_children(&mut n.walk())
                .filter(|c| c.named_child_count() != 0),
        );
    }
    true
}

pub(super) fn safe_python(src: &str) -> bool {
    if !safe_mapping(src) {
        return false;
    }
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
            let assignment = trimmed.starts_with('=') && !trimmed.starts_with("==");
            // A quoted key ends before its colon. Let the syntax tree
            // distinguish mapping entries from comments and ordinary strings.
            let quoted = quoted_key(rest);
            if !assignment && !quoted && !trimmed.starts_with([':', ',']) {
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
                if !tree.as_ref().is_some_and(|t| {
                    !t.root_node().has_error() && safe_bindings(t.root_node(), &lower, false)
                }) {
                    return false;
                }
            }
            if !assignment {
                continue;
            }
            let Some(root) = tree.as_ref().map(|t| t.root_node()) else {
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
