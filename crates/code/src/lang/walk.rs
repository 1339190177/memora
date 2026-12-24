//! Shared definition walker for the newly added languages. Each family still
//! supplies node-kind rules for symbols, owners, calls and imports.
use super::semantic;
use super::{Family, docs_before, fingerprint, ident_ok, legacy_fingerprint, line, site, text};
use crate::graph::Site;
use crate::imports::Import;
use crate::parse::{ExtractMode, Symbol, ValueFlow, shadow};
use std::collections::BTreeSet;
use tree_sitter::Node;

pub struct Spec<Definition, Owner, Call> {
    pub family: Family,
    pub definition: Definition,
    pub owner: Owner,
    pub call: Call,
    pub imports: fn(Node, &str) -> Vec<Import>,
}

pub struct Def<'a> {
    pub kind: &'static str,
    pub name_node: Node<'a>,
    pub name: String,
    pub owner: Option<String>,
}

pub fn extract<'tree>(
    spec: &Spec<
        impl Fn(Node<'tree>, &'tree str) -> Option<Def<'tree>>,
        impl Fn(Node, &str, &str) -> Option<String>,
        impl Fn(Node, &str) -> Option<Site>,
    >,
    root: Node<'tree>,
    src: &'tree str,
    mode: ExtractMode,
) -> (Vec<Symbol>, Vec<Import>) {
    extract_with_types(spec, root, src, mode, |_, _| None)
}

pub fn extract_with_types<'tree, Types: IntoIterator<Item = (Site, semantic::TypeRelation)>>(
    spec: &Spec<
        impl Fn(Node<'tree>, &'tree str) -> Option<Def<'tree>>,
        impl Fn(Node, &str, &str) -> Option<String>,
        impl Fn(Node, &str) -> Option<Site>,
    >,
    root: Node<'tree>,
    src: &'tree str,
    mode: ExtractMode,
    type_uses: impl Fn(Node, &str) -> Types,
) -> (Vec<Symbol>, Vec<Import>) {
    extract_with_facts(
        spec,
        root,
        src,
        mode,
        |node, _| node,
        |node, src, symbol| {
            for (site, relation) in type_uses(node, src) {
                semantic::push_type_site(symbol, site, relation);
            }
        },
    )
}

pub fn extract_with_facts<'tree>(
    spec: &Spec<
        impl Fn(Node<'tree>, &'tree str) -> Option<Def<'tree>>,
        impl Fn(Node, &str, &str) -> Option<String>,
        impl Fn(Node, &str) -> Option<Site>,
    >,
    root: Node<'tree>,
    src: &'tree str,
    mode: ExtractMode,
    declaration_node: for<'a> fn(Node<'a>, &Def<'a>) -> Node<'a>,
    observe: impl Fn(Node, &str, &mut Symbol),
) -> (Vec<Symbol>, Vec<Import>) {
    let with_chunks = mode.chunks();
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut returns = mode.deep().then(Vec::<ValueFlow>::new);
    let mut bindings = (mode == ExtractMode::Fast
        && spec.family != Family::Go
        && !super::qualified::supports(spec.family))
    .then(shadow::Bindings::default);
    let mut stack = vec![(root, String::new(), None::<usize>)];
    while let Some((node, mut owner, mut parent)) = stack.pop() {
        if let Some(bindings) = &mut bindings {
            bindings.observe(parent, node, src);
        }
        if with_chunks && let Some(i) = parent {
            symbols[i].observe_behavior(spec.family, node, src);
        }
        if let Some(next) = (spec.owner)(node, src, &owner) {
            owner = next;
        }
        if mode.relations()
            && let Some(i) = parent
            && let Some(mut call) = (spec.call)(node, src)
        {
            let implicit_constructor = match spec.family {
                Family::Dart => call.inference.as_deref() == Some(super::dart::IMPLICIT),
                Family::Kotlin => {
                    call.receiver.is_empty()
                        && node
                            .named_child(0)
                            .is_some_and(|callee| callee.kind() == "identifier")
                        && super::jvm::kotlin_constructor(node, &call.name, src)
                }
                _ => false,
            };
            if implicit_constructor && symbols[i].constructs.len() < 1024 {
                let mut candidate = call.clone();
                candidate.inference = Some(crate::graph::CONSTRUCTOR_CANDIDATE.into());
                symbols[i].constructs.insert(candidate);
            }
            let relation = match spec.family {
                Family::Ruby if super::ruby::constructor(node, src).is_some() => "CONSTRUCTS",
                Family::Swift if call.inference.as_deref() == Some(super::swift::CONSTRUCTOR) => {
                    "CONSTRUCTS"
                }
                Family::Dart if call.inference.as_deref() == Some(super::dart::EXPLICIT) => {
                    "CONSTRUCTS"
                }
                Family::Julia if call.inference.as_deref() == Some(super::julia::CONSTRUCTOR) => {
                    "CONSTRUCTS"
                }
                _ => mode.call_kind(node),
            };
            call.returned = matches!(relation, "CALLS" | "ASYNC_CALLS")
                && returns.as_ref().is_some_and(|flows| flows[i].returns(node));
            if matches!(relation, "CALLS" | "ASYNC_CALLS")
                && returns
                    .as_ref()
                    .is_some_and(|flows| flows[i].forwards_parameter(spec.family, node, src))
                && symbols[i].data_flows.len() < 1024
            {
                symbols[i].data_flows.insert(call.clone());
            }
            match relation {
                "CONSTRUCTS" if symbols[i].constructs.len() < 1024 => {
                    symbols[i].constructs.insert(call);
                }
                "ASYNC_CALLS" if symbols[i].async_calls.len() < 1024 => {
                    symbols[i].async_calls.insert(call);
                }
                _ if symbols[i].calls.len() < 1024 => {
                    symbols[i].calls.insert(call);
                }
                _ => {}
            }
        }
        if let Some(def) = (spec.definition)(node, src) {
            let valid = match spec.family {
                Family::Bash | Family::Zsh => super::shell::valid_name(&def.name),
                Family::Haskell | Family::Ocaml => super::apostrophe_ident_ok(&def.name),
                Family::FSharp => super::fsharp::identifier(&def.name),
                Family::Julia => super::julia::identifier(&def.name),
                Family::Ruby => super::ruby::valid_name(&def.name),
                Family::Objc => super::objc::valid_name(&def.name),
                Family::Elixir | Family::Erlang => super::beam::name_ok(&def.name),
                Family::Clojure | Family::ClojureScript | Family::R => {
                    def.name.len() <= 180 && !def.name.is_empty()
                }
                _ => ident_ok(&def.name),
            };
            if !valid {
                // skip malformed names but keep walking children
            } else {
                let declaration = declaration_node(node, &def);
                if let Some(explicit) = &def.owner {
                    owner.clone_from(explicit);
                }
                let name = if spec.family == Family::Julia && def.kind == "function" {
                    std::borrow::Cow::Owned(super::julia::method_name(node, src, &def.name))
                } else if spec.family == Family::Scala && def.kind == "object" {
                    // Scala companions occupy different type and term namespaces.
                    std::borrow::Cow::Owned(format!("{}$", def.name))
                } else {
                    std::borrow::Cow::Borrowed(def.name.as_str())
                };
                owner = if super::beam::supports(spec.family) {
                    super::beam::qualified(spec.family, node, src, &owner, &def)
                } else if owner.is_empty() {
                    name.into_owned()
                } else if spec.family == Family::Php && parent.is_none() {
                    format!("{owner}\\{}", def.name)
                } else if !super::qualified::supports(spec.family)
                    && def.kind != "field"
                    && (owner == def.name || owner.ends_with(&format!("::{}", def.name)))
                {
                    owner
                } else {
                    format!("{owner}::{name}")
                };
                if owner.len() <= 512 {
                    if let Some(bindings) = &mut bindings {
                        bindings.enter(parent);
                    }
                    parent = Some(symbols.len());
                    if let Some(returns) = &mut returns {
                        returns.push(ValueFlow::collect(spec.family, node, src));
                    }
                    let (signature, body_hash) =
                        fingerprint(declaration, def.name_node, src, &def.name);
                    let legacy_body_hash =
                        legacy_fingerprint(declaration, def.name_node, src, &def.name);
                    symbols.push(Symbol {
                        behavior: String::new(),
                        facts: vec![],
                        flow: Default::default(),
                        http: Default::default(),
                        is_test: semantic::is_test_name(spec.family, &def.name, node, src),
                        name: def.name,
                        qualified: owner.clone(),
                        kind: def.kind.into(),
                        start: declaration.start_position().row + 1,
                        end: declaration.end_position().row + 1,
                        chunks: if with_chunks {
                            crate::chunk::split(declaration, src, docs_before(declaration, src))
                        } else {
                            Vec::new()
                        },
                        calls: BTreeSet::new(),
                        types: BTreeSet::new(),
                        param_types: BTreeSet::new(),
                        return_types: BTreeSet::new(),
                        implements: BTreeSet::new(),
                        extends: BTreeSet::new(),
                        inherits: BTreeSet::new(),
                        fields: BTreeSet::new(),
                        writes: BTreeSet::new(),
                        accesses: BTreeSet::new(),
                        constructs: BTreeSet::new(),
                        async_calls: BTreeSet::new(),
                        data_flows: BTreeSet::new(),
                        http_calls: BTreeSet::new(),
                        emits: BTreeSet::new(),
                        listens_on: BTreeSet::new(),
                        handles_tool: BTreeSet::new(),
                        handles_grpc: BTreeSet::new(),
                        handles_graphql: BTreeSet::new(),
                        handles_trpc: BTreeSet::new(),
                        configures: BTreeSet::new(),
                        resource_depends_on: BTreeSet::new(),
                        tests: BTreeSet::new(),
                        signature,
                        docstring_bytes: 0,
                        body_hash,
                        legacy_body_hash: legacy_body_hash.into(),
                        similarity_sketch: if mode.deep() && def.kind == "function" {
                            crate::similarity::sketch(node, src)
                        } else {
                            None
                        },
                    });
                }
            }
        }
        if mode.deep()
            && let Some(index) = parent
        {
            observe(node, src, &mut symbols[index]);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push((child, owner.clone(), parent));
        }
    }
    if let Some(bindings) = bindings {
        bindings.prune(&mut symbols);
    }
    symbols.sort_by_key(|s| s.start);
    let imports = if mode.relations() {
        if mode.deep() {
            semantic::attach(spec.family, root, src, &mut symbols);
        }
        (spec.imports)(root, src)
    } else {
        Vec::new()
    };
    (symbols, imports)
}

pub fn name_field<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, String)> {
    let id = node.child_by_field_name("name")?;
    let name = text(id, src);
    ident_ok(name).then(|| (id, name.to_owned()))
}

pub fn call_named(node: Node, src: &str, function_field: &str) -> Option<Site> {
    let mut function = node.child_by_field_name(function_field)?;
    while matches!(
        function.kind(),
        "parenthesized_expression" | "generic_function" | "instantiation_expression"
    ) {
        function = function
            .child_by_field_name("function")
            .or_else(|| function.named_child(0))?;
    }
    match function.kind() {
        "identifier" | "type_identifier" | "simple_identifier" | "field_identifier" => site(
            text(function, src),
            "",
            line(function),
            super::col(function),
        ),
        "selector_expression"
        | "member_expression"
        | "field_expression"
        | "field_access"
        | "navigation_expression" => {
            let (method, object) = match function.kind() {
                "selector_expression" => ("field", "operand"),
                "member_expression" => ("property", "object"),
                "field_access" => ("field", "object"),
                "field_expression" => ("field", "argument"),
                _ => ("", ""),
            };
            if function.kind() == "navigation_expression" {
                let name_node =
                    function.named_child(function.named_child_count().saturating_sub(1))?;
                let recv = function.named_child(0).map(|n| text(n, src)).unwrap_or("");
                let receiver = if super::ident_ok(recv) { recv } else { "*" };
                return site(
                    text(name_node, src),
                    receiver,
                    line(name_node),
                    super::col(name_node),
                );
            }
            let name_node = function.child_by_field_name(method)?;
            let recv = function
                .child_by_field_name(object)
                .map(|n| text(n, src))
                .unwrap_or("");
            let receiver = if super::simple_receiver(recv, ".") || matches!(recv, "self" | "this") {
                recv
            } else {
                "*"
            };
            site(
                text(name_node, src),
                receiver,
                line(name_node),
                super::col(name_node),
            )
        }
        "qualified_identifier" | "scoped_identifier" => {
            let raw = text(function, src);
            let name = raw.rsplit("::").next().unwrap_or(raw);
            let receiver = raw.rsplit_once("::").map(|(o, _)| o).unwrap_or("");
            site(name, receiver, line(function), super::col(function))
        }
        _ => None,
    }
}

pub fn bind_import(out: &mut Vec<Import>, node: Node, module: &str, original: &str, local: &str) {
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
