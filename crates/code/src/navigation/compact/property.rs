//! Disambiguate an asserted Python property from the factory used for setup.
//! This is a presentation hint. It cannot prove the runtime type of a factory result.
use super::{candidates::Seed, *};

fn asserted_field<'a>(src: &'a str, class: &str, operation: &str) -> Option<&'a str> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let function = root.named_child(0)?;
    let body = function.child_by_field_name("body")?;
    let mut cursor = body.walk();
    let mut bindings = HashSet::new();
    for stmt in body.named_children(&mut cursor) {
        match stmt.kind() {
            "comment" => continue,
            "expression_statement" => {
                let expr = stmt.named_child(0)?;
                if expr.kind() == "call" || expr.kind() == "string" {
                    continue;
                }
                if expr.kind() != "assignment" {
                    return None;
                }
                let lhs = expr.child_by_field_name("left")?;
                if lhs.kind() != "identifier" {
                    return None;
                }
                let var = &src[lhs.byte_range()];
                bindings.remove(var);
                let rhs = expr.child_by_field_name("right")?;
                if rhs.kind() != "call" {
                    continue;
                }
                let callee = rhs.child_by_field_name("function")?;
                let receiver = callee.child_by_field_name("object").unwrap_or(callee);
                if receiver.kind() == "identifier" && &src[receiver.byte_range()] == class {
                    bindings.insert(var);
                }
            }
            "assert_statement" => {
                // Only inspect the predicate, never the diagnostic message.
                let mut stack = vec![stmt.named_child(0)?];
                let mut hit = None;
                for _ in 0..128 {
                    let Some(node) = stack.pop() else { return hit };
                    if node.kind() == "attribute" {
                        let obj = node.child_by_field_name("object")?;
                        let attr = node.child_by_field_name("attribute")?;
                        let field = &src[attr.byte_range()];
                        if obj.kind() == "identifier"
                            && bindings.contains(&src[obj.byte_range()])
                            && (operation == field
                                || operation
                                    .strip_suffix(field)
                                    .is_some_and(|s| s.ends_with('_')))
                            && !node
                                .parent()
                                .is_some_and(|p| p.child_by_field_name("function") == Some(node))
                        {
                            if hit.is_some() {
                                return None;
                            }
                            hit = Some(field);
                        }
                    }
                    if matches!(
                        node.kind(),
                        "lambda"
                            | "generator_expression"
                            | "list_comprehension"
                            | "dictionary_comprehension"
                            | "set_comprehension"
                            | "named_expression"
                    ) || node.named_child_count() > 64
                    {
                        return None;
                    }
                    let mut children = node.walk();
                    stack.extend(node.named_children(&mut children));
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

impl Plan {
    pub(super) fn property_pair(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        test: &Seed,
    ) -> Result<Vec<(usize, usize)>> {
        let Some((class, operation)) = test
            .symbol
            .strip_prefix("Test")
            .and_then(|s| s.split_once("::test_"))
        else {
            return Ok(vec![]);
        };
        let body = &self.files[test.file].lines[test.start - 1..test.end];
        if body.iter().any(|line| line.len() > 512) {
            return Ok(vec![]);
        }
        let src = body.join("\n");
        let Some(field) = asserted_field(src.trim_start(), class, operation) else {
            return Ok(vec![]);
        };
        let mut stmt = index.db.prepare_cached(
            "SELECT f.path,f.digest,s.first_line,s.last_line FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.qualified=?
             AND s.kind='function' AND s.is_test=0 AND f.path LIKE '%.py' LIMIT 2",
        )?;
        let mut rows = stmt.query(params![self.project, format!("{class}::{field}")])?;
        let Some(row) = rows.next()? else {
            return Ok(vec![]);
        };
        let path: String = row.get(0)?;
        let digest: String = row.get(1)?;
        let start = row.get::<_, i64>(2)? as usize;
        let end = row.get::<_, i64>(3)? as usize;
        if rows.next()?.is_some() || start < 2 || end < start || end - start >= 48 {
            return Ok(vec![]);
        }
        let Some(file) = self.file(allowed, &path, Some(&digest))? else {
            return Ok(vec![]);
        };
        let lines = &self.files[file].lines;
        if end > lines.len()
            || lines[start - 2].trim() != "@property"
            || lines[start - 2..end].iter().any(|line| line.len() > 512)
        {
            return Ok(vec![]);
        }
        // Keep the owner visible when presenting an otherwise isolated getter.
        let prefix = format!("class {class}");
        let Some(offset) = lines[..start - 2].iter().rev().take(512).position(|s| {
            s.trim_start()
                .strip_prefix(&prefix)
                .is_some_and(|tail| tail.starts_with(['(', ':']))
        }) else {
            return Ok(vec![]);
        };
        let header = start - 2 - offset;
        if lines[header - 1].len() > 512 {
            return Ok(vec![]);
        }
        let getter = Seed {
            file,
            start,
            end,
            role: Role::Definition,
            symbol: field.to_owned(),
            ..*test
        };
        self.offer(&getter, start - 1, end, 180.);
        self.offer(&getter, header, header, 160.);
        Ok(std::iter::once((file, header))
            .chain((start - 1..=end).map(|n| (file, n)))
            .chain((test.start..=test.end).map(|n| (test.file, n)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_bound_read_in_the_assertion_predicate() {
        let check = |s: &str| {
            let src = format!("def test_default_size():\n    x = Window.open()\n    {s}");
            asserted_field(&src, "Window", "default_size").map(str::to_owned)
        };
        assert_eq!(
            check("assert isinstance(x.size, int)").as_deref(),
            Some("size")
        );
        for s in [
            "assert y.size == 1",
            "assert x.resize == 1",
            "assert x.size() == 1",
            "assert True, x.size",
            "assert 'x.size'",
            "x = other()\n    assert x.size",
            "assert x.size and x.size",
            "assert any(x.size for x in xs)",
        ] {
            assert!(check(s).is_none(), "{s}");
        }
    }
}
