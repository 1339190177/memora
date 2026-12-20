//! Receiver hints from lexical bindings. Never retain the receiver
//! expression, and stop at a shadow even if its type is unknown.
use super::text;
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Types {
    fields: HashMap<(String, String), Option<String>>,
    returns: HashMap<(String, String), Option<String>>,
    callbacks: HashMap<(String, String), Option<String>>,
    langs: Lang,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Lang {
    #[default]
    Rust,
    Python,
    Script,
}

fn plain(s: &str) -> Option<&str> {
    (s.len() <= 180
        && s.split("::")
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')))
    .then_some(s)
}

fn ty<'a>(mut n: Node, src: &'a str) -> Option<&'a str> {
    while matches!(
        n.kind(),
        "reference_type" | "pointer_type" | "borrowed_type" | "optional_type" | "type_annotation"
    ) {
        n = n.child_by_field_name("type").or_else(|| n.named_child(0))?;
    }
    if matches!(n.kind(), "dynamic_type" | "abstract_type" | "impl_type") {
        n = n
            .child_by_field_name("trait")
            .or_else(|| n.child_by_field_name("type"))
            .or_else(|| n.named_child(0))?;
        return ty(n, src);
    }
    if n.kind() == "generic_type" {
        let inner = n.child_by_field_name("type")?;
        let name = text(inner, src).rsplit("::").next().unwrap_or("");
        if matches!(name, "Arc" | "Rc" | "Box")
            && let Some(args) = n.child_by_field_name("type_arguments")
            && let Some(first) = args.named_child(0)
        {
            return ty(first, src);
        }
        n = inner;
    }
    if n.kind() == "scoped_type_identifier" {
        let raw = text(n, src);
        return plain(raw.rsplit("::").next().unwrap_or(raw));
    }
    let raw = text(n, src).trim();
    let raw = raw.strip_prefix("dyn ").unwrap_or(raw);
    let raw = raw.split('<').next().unwrap_or(raw).trim();
    let raw = raw.rsplit("::").next().unwrap_or(raw);
    plain(raw)
}

fn mentions(n: Node, name: &str, src: &str) -> bool {
    text(n, src)
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|s| s == name)
}

fn record(
    map: &mut HashMap<(String, String), Option<String>>,
    owner: &str,
    name: &str,
    value: Option<String>,
) {
    let key = (owner.to_owned(), name.to_owned());
    map.entry(key)
        .and_modify(|v| *v = None)
        .or_insert(value.filter(|v| v.len() <= 180));
}

// For self.with_store(|db| ...), infer the unannotated parameter only
// from an unambiguous method with a single, unary callback argument.
fn callback_argument(method: Node, src: &str) -> Option<String> {
    let args = method.child_by_field_name("parameters")?;
    if args.named_child_count() != 2 || args.named_child(0)?.kind() != "self_parameter" {
        return None;
    }
    let callback = args
        .named_child(1)?
        .child_by_field_name("type")?
        .child_by_field_name("trait")?;
    if callback.kind() != "function_type"
        || !matches!(
            text(callback.child_by_field_name("trait")?, src),
            "Fn" | "FnMut" | "FnOnce"
        )
    {
        return None;
    }
    let params = callback.child_by_field_name("parameters")?;
    if params.named_child_count() != 1 {
        return None;
    }
    ty(params.named_child(0)?, src).map(str::to_owned)
}

impl Types {
    pub(super) fn collect(root: Node, src: &str) -> Self {
        let mut result = Self {
            langs: match root.kind() {
                "module" => Lang::Python,
                "program" => Lang::Script,
                _ => Lang::Rust,
            },
            ..Self::default()
        };
        let mut stack = vec![root];
        while let Some(item) = stack.pop() {
            match item.kind() {
                "struct_item"
                | "class_definition"
                | "class_declaration"
                | "abstract_class_declaration" => {
                    if let Some(owner) = item
                        .child_by_field_name("name")
                        .and_then(|n| ty(n, src).or_else(|| plain(text(n, src))))
                    {
                        result.collect_fields(item, src, owner);
                    }
                }
                "impl_item" => {
                    if let Some(owner) = item.child_by_field_name("type").and_then(|n| ty(n, src)) {
                        result.collect_returns(item, src, owner);
                    }
                }
                "function_item"
                | "function_definition"
                | "function_declaration"
                | "generator_function_declaration" => {
                    if let Some(name) = item.child_by_field_name("name") {
                        let value = item
                            .child_by_field_name("return_type")
                            .or_else(|| item.child_by_field_name("result"))
                            .map(|n| text(n, src).to_owned());
                        record(&mut result.returns, "", text(name, src), value);
                    }
                }
                _ => {}
            }
            let mut cursor = item.walk();
            for child in item.named_children(&mut cursor) {
                stack.push(child);
            }
        }
        result
    }

    fn collect_fields(&mut self, item: Node, src: &str, owner: &str) {
        let Some(body) = item.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            match member.kind() {
                "field_declaration" | "public_field_definition" | "property_signature" => {
                    let Some(name) = member
                        .child_by_field_name("name")
                        .or_else(|| member.child_by_field_name("property"))
                    else {
                        continue;
                    };
                    let value = member
                        .child_by_field_name("type")
                        .map(|n| text(n, src).to_owned());
                    record(&mut self.fields, owner, text(name, src), value);
                }
                "function_definition" | "method_definition" | "function_item" => {
                    let Some(name) = member.child_by_field_name("name") else {
                        continue;
                    };
                    let value = member
                        .child_by_field_name("return_type")
                        .or_else(|| member.child_by_field_name("result"))
                        .map(|n| text(n, src).to_owned());
                    record(&mut self.returns, owner, text(name, src), value);
                }
                "expression_statement" | "assignment" => {
                    self.collect_python_field(member, src, owner);
                }
                _ => {
                    if member.kind() == "block" || member.kind() == "class_body" {
                        let mut inner = member.walk();
                        for child in member.named_children(&mut inner) {
                            if child.kind() == "expression_statement" {
                                self.collect_python_field(child, src, owner);
                            }
                        }
                    }
                }
            }
        }
        if item.kind() == "class_definition" {
            self.collect_python_init_fields(item, src, owner);
        }
    }

    fn collect_python_init_fields(&mut self, class: Node, src: &str, owner: &str) {
        let Some(body) = class.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            if member.kind() != "function_definition" {
                continue;
            }
            let Some(name) = member.child_by_field_name("name") else {
                continue;
            };
            if text(name, src) != "__init__" {
                continue;
            }
            let Some(fn_body) = member.child_by_field_name("body") else {
                continue;
            };
            let mut b = fn_body.walk();
            for stmt in fn_body.named_children(&mut b) {
                self.collect_python_field(stmt, src, owner);
            }
        }
    }

    fn collect_python_field(&mut self, node: Node, src: &str, owner: &str) {
        let assign = if node.kind() == "expression_statement" {
            node.named_child(0)
        } else {
            Some(node)
        };
        let Some(assign) = assign.filter(|n| n.kind() == "assignment") else {
            return;
        };
        let Some(left) = assign.child_by_field_name("left") else {
            return;
        };
        if left.kind() != "attribute" {
            return;
        }
        let Some(object) = left.child_by_field_name("object") else {
            return;
        };
        if text(object, src) != "self" {
            return;
        }
        let Some(attr) = left.child_by_field_name("attribute") else {
            return;
        };
        let value = assign
            .child_by_field_name("type")
            .and_then(|n| ty(n, src).map(str::to_owned))
            .or_else(|| {
                assign
                    .child_by_field_name("right")
                    .and_then(|n| self.constructor_name(n, src, owner))
            });
        record(&mut self.fields, owner, text(attr, src), value);
    }

    fn collect_returns(&mut self, item: Node, src: &str, owner: &str) {
        let Some(body) = item.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            if member.kind() != "function_item" {
                continue;
            }
            let Some(name) = member.child_by_field_name("name") else {
                continue;
            };
            let value = member
                .child_by_field_name("return_type")
                .map(|n| text(n, src).to_owned());
            if self.langs == Lang::Rust {
                record(
                    &mut self.callbacks,
                    owner,
                    text(name, src),
                    callback_argument(member, src),
                );
            }
            record(&mut self.returns, owner, text(name, src), value);
        }
    }

    fn constructor_name(&self, mut node: Node, src: &str, owner: &str) -> Option<String> {
        if node.kind() == "await_expression" {
            node = node.named_child(0)?;
        }
        if node.kind() == "new_expression" {
            let ctor = node.child_by_field_name("constructor")?;
            return ty(ctor, src)
                .or_else(|| plain(text(ctor, src)))
                .map(str::to_owned);
        }
        if matches!(node.kind(), "call" | "call_expression") {
            let fun = node.child_by_field_name("function")?;
            if fun.kind() == "identifier" || fun.kind() == "type_identifier" {
                let name = text(fun, src);
                if name.starts_with(char::is_uppercase) {
                    return Some(name.into());
                }
            }
        }
        self.initializer(node, src, owner)
    }

    fn initializer(&self, mut node: Node, src: &str, owner: &str) -> Option<String> {
        let tried = node.kind() == "try_expression";
        if tried {
            node = node.named_child(0)?;
        }
        if node.kind() == "await_expression" {
            node = node.named_child(0)?;
        }
        if node.kind() == "struct_expression" {
            let name = ty(node.child_by_field_name("name")?, src)?;
            return Some(if name == "Self" { owner } else { name }.into());
        }
        if node.kind() == "new_expression" {
            return self.constructor_name(node, src, owner);
        }
        if !matches!(node.kind(), "call_expression" | "call") {
            return None;
        }
        let fun = node.child_by_field_name("function")?;
        if fun.kind() == "identifier" {
            let name = text(fun, src);
            if name.starts_with(char::is_uppercase) {
                return Some(name.into());
            }
        }
        let raw = text(fun, src);
        // A local free function can supply the receiver of the next call,
        // including fallible initializers unwrapped with a question mark.
        if self.langs == Lang::Rust && fun.kind() == "identifier" {
            let ret = self.returns.get(&(String::new(), raw.into()))?.as_deref()?;
            let value = if tried { unwrap_wrapper(ret)? } else { ret };
            return (!is_wrapper(value))
                .then(|| normalize_type(value))
                .flatten();
        }
        let (class, method) = raw.rsplit_once("::").or_else(|| raw.rsplit_once('.'))?;
        let class = if matches!(class, "Self" | "self" | "this") {
            owner
        } else {
            plain(class.rsplit("::").next().unwrap_or(class))?
        };
        if let Some(ret) = self.returns.get(&(class.into(), method.into())) {
            let mut ret = ret.as_deref()?;
            if tried && let Some(inner) = unwrap_wrapper(ret) {
                ret = inner;
            }
            if is_wrapper(ret) {
                return None;
            }
            return Some(if ret == "Self" {
                class.to_string()
            } else {
                normalize_type(ret)?
            });
        }
        (matches!(
            method,
            "new" | "open" | "default" | "connect" | "load" | "from"
        ) && class.rsplit("::").next()?.starts_with(char::is_uppercase))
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
        normalize_type(value)
    }

    fn call_return(
        &self,
        obj: Node,
        src: &str,
        qualified: &str,
        server: &super::http::Server,
    ) -> Option<(String, &'static str)> {
        let owner = qualified
            .rsplit_once("::")
            .map_or("", |x| x.0.split('<').next().unwrap_or(""));
        let mut node = obj;
        let tried = node.kind() == "try_expression";
        if tried {
            node = node.named_child(0)?;
        }
        if node.kind() == "await_expression" {
            node = node.named_child(0)?;
        }
        if !matches!(node.kind(), "call_expression" | "call") {
            return None;
        }
        let mut fun = node.child_by_field_name("function")?;
        while fun.kind() == "generic_function" {
            fun = fun.child_by_field_name("function")?;
        }
        let (class, method) = match fun.kind() {
            "field_expression" | "attribute" | "member_expression" => {
                let object = fun
                    .child_by_field_name("value")
                    .or_else(|| fun.child_by_field_name("object"))?;
                let method = fun
                    .child_by_field_name("field")
                    .or_else(|| fun.child_by_field_name("attribute"))
                    .or_else(|| fun.child_by_field_name("property"))?;
                let class = if matches!(text(object, src), "self" | "this" | "Self") {
                    owner.to_string()
                } else {
                    self.receiver(object, src, qualified, server)?.0
                };
                (class, text(method, src).to_string())
            }
            "scoped_identifier" => {
                let path = fun.child_by_field_name("path")?;
                let name = fun.child_by_field_name("name")?;
                let class = if text(path, src) == "Self" {
                    owner.to_string()
                } else {
                    ty(path, src)
                        .or_else(|| plain(text(path, src)))?
                        .to_string()
                };
                (class, text(name, src).to_string())
            }
            "identifier" => (String::new(), text(fun, src).to_string()),
            _ => return None,
        };
        if let Some(ret) = self.returns.get(&(class.clone(), method.clone())) {
            let mut ret = ret.as_deref()?;
            if tried && let Some(inner) = unwrap_wrapper(ret) {
                ret = inner;
            }
            if is_wrapper(ret) {
                return None;
            }
            let ret = if ret == "Self" {
                class.clone()
            } else {
                normalize_type(ret)?
            };
            return Some((ret, "constructor"));
        }
        if class.is_empty() {
            return None;
        }
        (matches!(
            method.as_str(),
            "new" | "open" | "default" | "connect" | "load"
        ) && class.starts_with(char::is_uppercase))
        .then_some((class, "constructor"))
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
        if matches!(
            obj.kind(),
            "call_expression" | "call" | "try_expression" | "await_expression"
        ) {
            return self.call_return(obj, src, qualified, server);
        }
        let compact = raw
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let name = compact.as_str();
        if let Some(field) = name
            .strip_prefix("self.")
            .or_else(|| name.strip_prefix("this."))
        {
            let (field, locked) = field
                .strip_suffix(".lock().unwrap()")
                .map_or((field, false), |s| (s, true));
            if field.contains('.') || field.contains('(') {
                return None;
            }
            return Some((self.field(qualified, field, locked)?, "field_type"));
        }
        if !matches!(obj.kind(), "identifier" | "type_identifier") {
            return None;
        }
        let mut child = obj;
        let mut budget = 256;
        while let Some(parent) = child.parent() {
            if matches!(
                parent.kind(),
                "block" | "statement_block" | "class_body" | "program" | "module"
            ) {
                let mut prev = child.prev_named_sibling();
                while let Some(stmt) = prev {
                    if budget == 0 {
                        return None;
                    }
                    budget -= 1;
                    if let Some(found) = self.binding_from_stmt(stmt, name, src, owner) {
                        return found;
                    }
                    prev = stmt.prev_named_sibling();
                }
            }
            match parent.kind() {
                "function_item"
                | "closure_expression"
                | "function_definition"
                | "function_declaration"
                | "method_definition"
                | "generator_function_declaration"
                | "arrow_function" => {
                    if self.parameter_mentions(parent, name, src) {
                        if parent.kind() == "closure_expression"
                            && self.langs == Lang::Rust
                            && let Some(params) = parent.child_by_field_name("parameters")
                            && params.named_child_count() == 1
                            && text(params.named_child(0)?, src) == name
                            && let Some(args) = parent.parent()
                            && args.kind() == "arguments"
                            && args.named_child_count() == 1
                            && let Some(fun) = args.parent()?.child_by_field_name("function")
                            && fun.kind() == "field_expression"
                            && text(fun.child_by_field_name("value")?, src) == "self"
                        {
                            let method = text(fun.child_by_field_name("field")?, src);
                            let hint = self
                                .callbacks
                                .get(&(owner.to_owned(), method.to_owned()))?
                                .as_ref()?;
                            return Some((hint.clone(), "closure_parameter"));
                        }
                        return self.parameter_type(parent, name, src);
                    }
                    if parent.kind() != "closure_expression" && parent.kind() != "arrow_function" {
                        return None;
                    }
                }
                "for_expression" | "match_arm" | "for_statement" | "for_in_statement"
                    if parent
                        .child_by_field_name("pattern")
                        .or_else(|| parent.child_by_field_name("left"))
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

    fn binding_from_stmt(
        &self,
        stmt: Node,
        name: &str,
        src: &str,
        owner: &str,
    ) -> Option<Option<(String, &'static str)>> {
        match stmt.kind() {
            "let_declaration" => {
                let pattern = stmt.child_by_field_name("pattern")?;
                if !mentions(pattern, name, src) {
                    return None;
                }
                if text(pattern, src) != name {
                    return Some(None);
                }
                if let Some(t) = stmt.child_by_field_name("type") {
                    return Some(ty(t, src).map(|t| (t.into(), "local_type")));
                }
                Some(
                    stmt.child_by_field_name("value")
                        .and_then(|v| self.initializer(v, src, owner))
                        .map(|t| (t, "constructor")),
                )
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut cursor = stmt.walk();
                for decl in stmt.named_children(&mut cursor) {
                    if decl.kind() != "variable_declarator" {
                        continue;
                    }
                    let Some(pattern) = decl.child_by_field_name("name") else {
                        continue;
                    };
                    if !mentions(pattern, name, src) {
                        continue;
                    }
                    if text(pattern, src) != name {
                        return Some(None);
                    }
                    if let Some(t) = decl.child_by_field_name("type") {
                        return Some(ty(t, src).map(|t| (t.into(), "local_type")));
                    }
                    return Some(
                        decl.child_by_field_name("value")
                            .and_then(|v| self.constructor_name(v, src, owner))
                            .map(|t| (t, "constructor")),
                    );
                }
                None
            }
            "expression_statement" => {
                let assign = stmt.named_child(0)?;
                self.binding_from_stmt(assign, name, src, owner)
            }
            "assignment" => {
                let left = stmt.child_by_field_name("left")?;
                if !mentions(left, name, src) {
                    return None;
                }
                if text(left, src) != name {
                    return Some(None);
                }
                if let Some(t) = stmt.child_by_field_name("type") {
                    return Some(ty(t, src).map(|t| (t.into(), "local_type")));
                }
                Some(
                    stmt.child_by_field_name("right")
                        .and_then(|v| self.constructor_name(v, src, owner))
                        .map(|t| (t, "constructor")),
                )
            }
            _ => None,
        }
    }

    fn parameter_mentions(&self, parent: Node, name: &str, src: &str) -> bool {
        let Some(params) = parent.child_by_field_name("parameters") else {
            return parent.kind() == "closure_expression" && mentions(parent, name, src);
        };
        mentions(params, name, src)
    }

    fn parameter_type(
        &self,
        parent: Node,
        name: &str,
        src: &str,
    ) -> Option<(String, &'static str)> {
        let params = parent.child_by_field_name("parameters")?;
        let mut cursor = params.walk();
        for p in params.named_children(&mut cursor) {
            let pattern = p
                .child_by_field_name("pattern")
                .or_else(|| p.child_by_field_name("name"))
                .unwrap_or(p);
            if !mentions(pattern, name, src) {
                continue;
            }
            let ident = text(pattern, src)
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("mut ")
                .trim();
            if ident != name && text(pattern, src) != name {
                return None;
            }
            if let Some(t) = p
                .child_by_field_name("type")
                .and_then(|n| ty(n, src).map(str::to_owned))
            {
                return Some((t, "parameter_type"));
            }
            if self.langs == Lang::Python
                && p.kind() == "typed_parameter"
                && let Some(t) = p.named_child(1).and_then(|n| ty(n, src))
            {
                return Some((t.into(), "parameter_type"));
            }
            return None;
        }
        None
    }
}

fn unwrap_wrapper(ret: &str) -> Option<&str> {
    let ret = ret.trim();
    let (wrapper, args) = ret.strip_suffix('>')?.split_once('<')?;
    if !matches!(
        wrapper.trim(),
        "Result" | "Option" | "anyhow::Result" | "std::io::Result"
    ) {
        return None;
    }
    args.split(',').next().map(str::trim)
}

fn is_wrapper(ret: &str) -> bool {
    let name = ret
        .trim()
        .split('<')
        .next()
        .unwrap_or(ret)
        .rsplit("::")
        .next()
        .unwrap_or(ret);
    matches!(name, "Result" | "Option")
}

fn normalize_type(raw: &str) -> Option<String> {
    let mut raw = raw.trim();
    loop {
        raw = raw.trim_start_matches('&').trim();
        raw = raw.strip_prefix("mut ").unwrap_or(raw).trim();
        let peeled = ["Arc<", "Rc<", "Box<"].into_iter().find_map(|prefix| {
            raw.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix('>'))
        });
        if let Some(inner) = peeled {
            raw = inner.split(',').next().unwrap_or(inner).trim();
            continue;
        }
        break;
    }
    let raw = raw.split('<').next().unwrap_or(raw).trim();
    let raw = raw.rsplit("::").next().unwrap_or(raw);
    plain(raw).map(str::to_owned)
}

#[test]
fn callback_type_does_not_cross_shadow_or_ambiguous_declaration() {
    let src = r#"
        impl Server {
            fn with(&self, f: impl FnOnce(&mut Db)) {}
            fn other(&self, f: impl FnOnce(&Db)) {}
            fn other(&self, f: impl FnOnce(&Other)) {}
            fn run(&self) {
                self.with(|db| db.read());
                self.with(|db| { let db = unknown(); db.shadowed(); });
                self.other(|db| db.ambiguous());
            }
        }
    "#;
    let language = super::grammar(std::path::Path::new("lib.rs")).unwrap();
    let symbols = super::extract_with(
        language,
        super::Family::Rust,
        src,
        super::ExtractMode::Graph,
    )
    .unwrap()
    .symbols;
    let calls = &symbols.iter().find(|s| s.name == "run").unwrap().calls;
    let site = |name: &str| calls.iter().find(|s| s.name == name).unwrap();
    assert_eq!(site("read").inferred_type.as_deref(), Some("Db"));
    assert_eq!(site("read").inference.as_deref(), Some("closure_parameter"));
    assert!(site("shadowed").inferred_type.is_none());
    assert!(site("ambiguous").inferred_type.is_none());
}
