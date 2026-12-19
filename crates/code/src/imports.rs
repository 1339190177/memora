//! File-scope bindings extracted from the same tree as definitions. Keep
//! unresolved names, so a missing dependency never picks a global namesake.
use tree_sitter::Node;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Import {
    pub local: String,
    pub module: String,
    pub original: String,
    pub line: usize,
}

fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

fn field<'a>(node: Node, key: &str, src: &'a str) -> Option<&'a str> {
    node.child_by_field_name(key).map(|n| text(n, src))
}

fn bind(out: &mut Vec<Import>, node: Node, module: &str, original: &str, local: &str) {
    if module.len() > 512
        || local.is_empty()
        || local.len() > 180
        || original.len() > 180
        || module.contains(['\n', '\r', '\0'])
        || memora_storage::sensitive(module)
    {
        return;
    }
    out.push(Import {
        local: local.into(),
        module: module.into(),
        original: original.into(),
        line: node.start_position().row + 1,
    });
}

fn rust(node: Node, src: &str, out: &mut Vec<Import>) {
    let mut stack = vec![(node, String::new())];
    while let Some((part, prefix)) = stack.pop() {
        let join = |s: &str| {
            if prefix.is_empty() {
                s.to_owned()
            } else {
                format!("{prefix}::{s}")
            }
        };
        match part.kind() {
            "scoped_use_list" => {
                if let Some(list) = part.child_by_field_name("list") {
                    let path = field(part, "path", src).unwrap_or("");
                    if path.len() + prefix.len() < 512 {
                        stack.push((list, join(path)));
                    }
                }
            }
            "use_wildcard" => {
                let item = text(part, src).trim_end_matches('*').trim_end_matches("::");
                let module = if item.is_empty() {
                    prefix.clone()
                } else {
                    join(item)
                };
                if !module.is_empty() {
                    bind(out, part, &module, "*", "*");
                }
            }
            "use_list" => {
                let mut cursor = part.walk();
                for child in part.named_children(&mut cursor) {
                    stack.push((child, prefix.clone()));
                }
            }
            "identifier" | "scoped_identifier" | "self" | "use_as_clause" => {
                let item = if part.kind() == "use_as_clause" {
                    let Some(path) = field(part, "path", src) else {
                        continue;
                    };
                    path
                } else {
                    text(part, src)
                };
                let full = if item == "self" {
                    prefix.clone()
                } else {
                    join(item)
                };
                let Some((module, name)) = full.rsplit_once("::") else {
                    bind(
                        out,
                        part,
                        &full,
                        "*",
                        field(part, "alias", src).unwrap_or(&full),
                    );
                    continue;
                };
                bind(
                    out,
                    part,
                    module,
                    name,
                    field(part, "alias", src).unwrap_or(name),
                );
            }
            _ => {}
        }
    }
}

fn javascript(node: Node, src: &str, out: &mut Vec<Import>) {
    let Some(spec) = field(node, "source", src) else {
        return;
    };
    let Some(clause) = node.named_child(0).filter(|n| n.kind() == "import_clause") else {
        return;
    };
    let module = spec.trim_matches(['\'', '"']);
    let mut cursor = clause.walk();
    for child in clause.named_children(&mut cursor) {
        match child.kind() {
            "identifier" => bind(out, child, module, "default", text(child, src)),
            "namespace_import" => {
                if let Some(name) = child.named_child(0) {
                    bind(out, child, module, "*", text(name, src))
                }
            }
            "named_imports" => {
                let mut cursor = child.walk();
                for item in child.named_children(&mut cursor) {
                    if let Some(name) = field(item, "name", src) {
                        bind(
                            out,
                            item,
                            module,
                            name,
                            field(item, "alias", src).unwrap_or(name),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn python(node: Node, src: &str, out: &mut Vec<Import>) {
    let module = field(node, "module_name", src);
    let mut cursor = node.walk();
    for item in node.children_by_field_name("name", &mut cursor) {
        let name = field(item, "name", src).unwrap_or_else(|| text(item, src));
        let alias = field(item, "alias", src);
        if let Some(module) = module {
            bind(out, item, module, name, alias.unwrap_or(name));
        } else {
            bind(out, item, name, "*", alias.unwrap_or(name));
        }
    }
}

pub fn extract(root: Node, src: &str) -> Vec<Import> {
    let mut out = vec![];
    let mut modules = std::collections::HashSet::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        match node.kind() {
            "use_declaration" => {
                if let Some(arg) = node.child_by_field_name("argument") {
                    rust(arg, src, &mut out)
                }
            }
            "mod_item" if node.child_by_field_name("body").is_none() => {
                if let Some(name) = field(node, "name", src) {
                    modules.insert(name);
                    bind(&mut out, node, &format!("self::{name}"), "*", name);
                }
            }
            "import_declaration" => {
                let mut pending = vec![node];
                while let Some(spec) = pending.pop() {
                    if spec.kind() == "import_spec" {
                        if let Some(raw) = field(spec, "path", src) {
                            let module = raw.trim_matches(['"', '`']);
                            let local = field(spec, "name", src)
                                .unwrap_or_else(|| module.rsplit('/').next().unwrap_or(""));
                            if !matches!(local, "_" | ".") {
                                bind(&mut out, spec, module, "*", local);
                            }
                        }
                    } else {
                        let mut cursor = spec.walk();
                        pending.extend(spec.named_children(&mut cursor));
                    }
                }
            }
            "import_from_statement" => python(node, src, &mut out),
            "import_statement" if root.kind() == "module" => python(node, src, &mut out),
            "import_statement" => javascript(node, src, &mut out),
            "export_statement" if node.child(1).is_some_and(|c| c.kind() == "default") => {
                let name = node
                    .child_by_field_name("declaration")
                    .and_then(|d| field(d, "name", src))
                    .or_else(|| {
                        node.child_by_field_name("value")
                            .filter(|n| n.kind() == "identifier")
                            .map(|n| text(n, src))
                    });
                if let Some(name) = name {
                    bind(&mut out, node, "", name, "default");
                }
            }
            _ => {}
        }
    }
    // "mod child; use child::T;" is relative to the declaring module,
    // even in a non-root file. Declarations may follow the use statement.
    for item in &mut out {
        if let Some(first) = item.module.split("::").next()
            && modules.contains(first)
        {
            item.module.insert_str(0, "self::");
        }
    }
    out
}
