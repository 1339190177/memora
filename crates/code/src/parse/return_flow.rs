use tree_sitter::Node;

fn sole_expression(node: Node<'_>, expression: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let mut children = node
        .named_children(&mut cursor)
        .filter(|child| !child.is_extra());
    children.next() == Some(expression) && children.next().is_none()
}

fn function_boundary(node: Node<'_>) -> bool {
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
pub(crate) fn returns_call(call: Node<'_>, definition: Node<'_>) -> bool {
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
