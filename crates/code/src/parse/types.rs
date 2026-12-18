//! Rust receiver hints from lexical bindings. Never retain the receiver
//! expression, and stop at a shadow even if its type is unknown.
use super::text;
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Types {
    fields: HashMap<(String, String), Option<String>>,
    returns: HashMap<(String, String), Option<String>>,
}

fn plain(s: &str) -> Option<&str> {
    (s.len() <= 180
        && s.split("::")
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')))
    .then_some(s)
}

fn ty<'a>(mut n: Node, src: &'a str) -> Option<&'a str> {
    while n.kind() == "reference_type" {
        n = n.child_by_field_name("type")?;
    }
    if n.kind() == "generic_type" {
        n = n.child_by_field_name("type")?;
    }
    plain(text(n, src))
}

fn mentions(n: Node, name: &str, src: &str) -> bool {
    text(n, src)
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|s| s == name)
}

impl Types {
    pub(super) fn collect(root: Node, src: &str) -> Self {
        let mut result = Self::default();
        let mut cursor = root.walk();
        for item in root.named_children(&mut cursor) {
            let (field, map) = match item.kind() {
                "struct_item" => ("name", &mut result.fields),
                "impl_item" => ("type", &mut result.returns),
                _ => continue,
            };
            let Some(owner) = item.child_by_field_name(field).and_then(|n| ty(n, src)) else {
                continue;
            };
            let Some(body) = item.child_by_field_name("body") else {
                continue;
            };
            let mut c = body.walk();
            for member in body.named_children(&mut c) {
                let Some(name) = member.child_by_field_name("name") else {
                    continue;
                };
                let value = match member.kind() {
                    "field_declaration" => member.child_by_field_name("type").map(|n| text(n, src)),
                    "function_item" => member
                        .child_by_field_name("return_type")
                        .map(|n| text(n, src)),
                    _ => continue,
                };
                let key = (owner.to_owned(), text(name, src).to_owned());
                map.entry(key)
                    .and_modify(|v| *v = None)
                    .or_insert(value.filter(|v| v.len() <= 180).map(str::to_owned));
            }
        }
        result
    }

    fn initializer(&self, mut node: Node, src: &str, owner: &str) -> Option<String> {
        let tried = node.kind() == "try_expression";
        if tried {
            node = node.named_child(0)?;
        }
        if node.kind() == "struct_expression" {
            let name = ty(node.child_by_field_name("name")?, src)?;
            return Some(if name == "Self" { owner } else { name }.into());
        }
        if node.kind() != "call_expression" {
            return None;
        }
        let fun = node.child_by_field_name("function")?;
        let (class, method) = text(fun, src).rsplit_once("::")?;
        let class = if class == "Self" {
            owner
        } else {
            plain(class)?
        };
        if let Some(ret) = self.returns.get(&(class.into(), method.into())) {
            let mut ret = ret.as_deref()?;
            if tried {
                let (wrapper, args) = ret.strip_suffix('>')?.split_once('<')?;
                if !matches!(
                    wrapper,
                    "Result" | "Option" | "anyhow::Result" | "std::io::Result"
                ) {
                    return None;
                }
                ret = args.split(',').next()?.trim();
            }
            return Some(if ret == "Self" { class } else { plain(ret)? }.into());
        }
        // The signature may live in another module. Keep conventional
        // constructors weaker than explicit annotations and known signatures.
        (matches!(method, "new" | "open" | "default" | "connect" | "load")
            && class.rsplit("::").next()?.starts_with(char::is_uppercase))
        .then(|| class.to_string())
    }

    pub(super) fn field(&self, qualified: &str, field: &str, locked: bool) -> Option<String> {
        let owner = qualified.rsplit_once("::")?.0.split('<').next()?;
        let mut value = self
            .fields
            .get(&(owner.into(), plain(field)?.into()))?
            .as_deref()?;
        if locked {
            value = value
                .strip_prefix("Arc<")
                .and_then(|s| s.strip_suffix('>'))
                .unwrap_or(value);
            value = value.strip_prefix("Mutex<")?.strip_suffix('>')?;
        }
        Some(plain(value)?.into())
    }

    pub(super) fn receiver(
        &self,
        obj: Node,
        src: &str,
        qualified: &str,
        server: &super::http::Server,
    ) -> Option<(String, &'static str)> {
        let owner = qualified
            .rsplit_once("::")
            .map_or("", |x| x.0.split('<').next().unwrap_or(""));
        let raw = text(obj, src);
        if raw.len() > 256 {
            return None;
        }
        let compact = raw
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let name = compact.as_str();
        if let Some(field) = name.strip_prefix("self.") {
            let (field, locked) = field
                .strip_suffix(".lock().unwrap()")
                .map_or((field, false), |s| (s, true));
            return Some((self.field(qualified, field, locked)?, "field_type"));
        }
        if obj.kind() != "identifier" {
            return None;
        }
        let mut child = obj;
        let mut budget = 256;
        while let Some(parent) = child.parent() {
            if parent.kind() == "block" {
                let mut prev = child.prev_named_sibling();
                while let Some(stmt) = prev {
                    if budget == 0 {
                        return None;
                    }
                    budget -= 1;
                    if stmt.kind() == "let_declaration" {
                        let pattern = stmt.child_by_field_name("pattern")?;
                        if mentions(pattern, name, src) {
                            if text(pattern, src) != name {
                                return None;
                            }
                            if let Some(t) = stmt.child_by_field_name("type") {
                                return Some((ty(t, src)?.into(), "local_type"));
                            }
                            return Some((
                                self.initializer(stmt.child_by_field_name("value")?, src, owner)?,
                                "constructor",
                            ));
                        }
                    }
                    prev = stmt.prev_named_sibling();
                }
            }
            match parent.kind() {
                "function_item" | "closure_expression" => {
                    let params = parent.child_by_field_name("parameters")?;
                    let mut cursor = params.walk();
                    for p in params.named_children(&mut cursor) {
                        let pattern = p.child_by_field_name("pattern").unwrap_or(p);
                        if mentions(pattern, name, src) {
                            if text(pattern, src) != name {
                                return None;
                            }
                            return Some((
                                ty(p.child_by_field_name("type")?, src)?.into(),
                                "parameter_type",
                            ));
                        }
                    }
                    if parent.kind() == "function_item" {
                        return None;
                    }
                }
                "for_expression" | "match_arm"
                    if parent
                        .child_by_field_name("pattern")
                        .is_some_and(|p| mentions(p, name, src)) =>
                {
                    return server.pattern_type(obj, src).map(|ty| (ty, "pattern_type"));
                }
                "if_expression" | "while_expression"
                    if parent.child_by_field_name("condition").is_some_and(|p| {
                        text(p, src).contains("let ") && mentions(p, name, src)
                    }) =>
                {
                    return None;
                }
                _ => {}
            }
            child = parent;
        }
        None
    }
}
