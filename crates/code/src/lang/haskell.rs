//! Haskell declarations, type signatures and function applications.
use super::apostrophe_ident_ok;
use super::{Family, col, field, line, semantic::TypeRelation, site, text, walk};
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

pub(super) const QUALIFIED_IMPORT: &str = "haskell_qualified_import";

pub(super) fn extract(root: Node<'_>, src: &str, mode: ExtractMode) -> (Vec<Symbol>, Vec<Import>) {
    let signatures = signatures(root, src);
    let qualified_imports = if mode.relations() {
        qualified_imports(root, src)
    } else {
        HashMap::new()
    };
    let declarations = RefCell::new(Vec::new());
    let (symbols, imports) = walk::extract_with_types(
        &walk::Spec {
            family: Family::Haskell,
            definition: |node, src| {
                let def = definition(node, src)?;
                if apostrophe_ident_ok(&def.name) {
                    declarations.borrow_mut().push(node);
                }
                Some(def)
            },
            owner: |_: Node, _: &str, _: &str| None,
            call: |node: Node<'_>, src: &str| call(node, src, &qualified_imports),
            imports,
        },
        root,
        src,
        mode,
        |node, src| type_uses(node, src, &signatures),
    );
    (
        combine_equations(declarations.into_inner(), symbols, src, &signatures),
        imports,
    )
}

fn combine_equations(
    mut declarations: Vec<Node<'_>>,
    symbols: Vec<Symbol>,
    src: &str,
    signatures: &Signatures<'_>,
) -> Vec<Symbol> {
    // The walker sorts by line and preserves visit order for same-line symbols.
    // Keep the node association before ordering equations by byte offset.
    declarations.sort_by_key(|node| line(*node));
    if declarations.len() != symbols.len()
        || declarations.iter().zip(&symbols).any(|(node, symbol)| {
            line(*node) != symbol.start
                || if node.kind() == "header" {
                    symbol.kind != "module"
                } else {
                    field(*node, "name", src) != Some(symbol.name.as_str())
                }
        })
    {
        return symbols;
    }
    let mut definitions = declarations.into_iter().zip(symbols).collect::<Vec<_>>();
    definitions.sort_by_key(|(node, _)| node.start_byte());
    let mut combined = Vec::<Symbol>::with_capacity(definitions.len());
    let mut previous = None;
    for (node, mut symbol) in definitions {
        if node.kind() == "header" {
            symbol.signature = export_signature(node, src);
        }
        let arity = equation_arity(node);
        if let Some((last, last_arity)) = previous
            && let Some(declaration) = combined.last_mut()
            && declaration.name == symbol.name
            && arity == Some(last_arity)
            && next_declaration(last) == Some(node)
        {
            declaration.end = symbol.end;
            declaration.chunks.append(&mut symbol.chunks);
            declaration.calls.append(&mut symbol.calls);
            declaration.async_calls.append(&mut symbol.async_calls);
            declaration.data_flows.append(&mut symbol.data_flows);
            declaration.types.append(&mut symbol.types);
            declaration.param_types.append(&mut symbol.param_types);
            declaration.return_types.append(&mut symbol.return_types);
            declaration.tests.append(&mut symbol.tests);
            declaration.is_test |= symbol.is_test;
            declaration.behavior.push_str(&symbol.behavior);
            declaration.similarity_sketch = None;
            let mut hash = blake3::Hasher::new();
            hash.update(declaration.body_hash.as_bytes());
            hash.update(symbol.body_hash.as_bytes());
            declaration.body_hash = hash.finalize().to_hex().to_string();
            if let Some(Some(ty)) = signatures.get(declaration.name.as_str()) {
                declaration.signature =
                    format!("{} :: {}", declaration.name, super::declaration(*ty, src),);
            }
        } else {
            combined.push(symbol);
        }
        previous = arity.map(|arity| (node, arity));
    }
    combined
}

fn equation_arity(node: Node<'_>) -> Option<usize> {
    if node.kind() != "function" || node.parent()?.kind() != "declarations" {
        return None;
    }
    let patterns = node.child_by_field_name("patterns")?;
    let mut cursor = patterns.walk();
    Some(
        patterns
            .named_children(&mut cursor)
            .filter(|node| !node.is_extra())
            .count(),
    )
}

fn next_declaration(node: Node<'_>) -> Option<Node<'_>> {
    let mut next = node.next_named_sibling()?;
    while matches!(next.kind(), "comment" | "haddock") {
        next = next.next_named_sibling()?;
    }
    Some(next)
}

fn definition<'a>(node: Node<'a>, src: &'a str) -> Option<walk::Def<'a>> {
    if node.kind() == "header" && node.parent()?.kind() == "haskell" {
        let module = node.child_by_field_name("module")?;
        let full_name = text(module, src);
        if !module_name_ok(full_name) {
            return None;
        }
        let name_node = module.named_child(module.named_child_count().checked_sub(1)?)?;
        let owner = full_name
            .rsplit_once('.')
            .map(|(prefix, _)| prefix.replace('.', "::"));
        return Some(walk::Def {
            kind: "module",
            name_node,
            name: text(name_node, src).to_owned(),
            owner,
        });
    }
    let kind = match node.kind() {
        "data_type" | "newtype" => "type",
        "type_synonym" => "alias",
        "class" => "interface",
        "function" | "bind" if node.parent()?.kind() == "declarations" => "function",
        _ => return None,
    };
    let name_node = node.child_by_field_name("name")?;
    let name = text(name_node, src).to_owned();
    Some(walk::Def {
        kind,
        name_node,
        name,
        owner: None,
    })
}

fn module_name_ok(name: &str) -> bool {
    name.len() <= 180 && name.split('.').all(apostrophe_ident_ok)
}

fn export_signature(header: Node<'_>, src: &str) -> String {
    let Some(module) = field(header, "module", src).filter(|name| module_name_ok(name)) else {
        return String::new();
    };
    if header.has_error() {
        return format!("module {module} () where");
    }
    let Some(exports) = header.child_by_field_name("exports") else {
        return format!("module {module} where");
    };
    let mut cursor = exports.walk();
    let names = exports
        .children_by_field_name("export", &mut cursor)
        .filter_map(|item| field(item, "variable", src))
        .filter(|name| apostrophe_ident_ok(name))
        .collect::<Vec<_>>();
    format!("module {module} ({}) where", names.join(", "))
}

fn imports(root: Node<'_>, src: &str) -> Vec<Import> {
    let Some(imports) = root.child_by_field_name("imports") else {
        return Vec::new();
    };
    let mut cursor = imports.walk();
    let mut result = Vec::new();
    for declaration in imports.children_by_field_name("import", &mut cursor) {
        let Some(module) = field(declaration, "module", src) else {
            continue;
        };
        let local = field(declaration, "alias", src).unwrap_or(module);
        if module.split('.').all(apostrophe_ident_ok) && local.split('.').all(apostrophe_ident_ok) {
            walk::bind_import(&mut result, declaration, module, "*", local);
        }
    }
    result
}

enum ImportNames<'src> {
    All,
    Only(HashSet<&'src str>),
    Hiding(HashSet<&'src str>),
}

fn qualified_imports<'src>(
    root: Node<'_>,
    src: &'src str,
) -> HashMap<&'src str, Option<ImportNames<'src>>> {
    let Some(imports) = root.child_by_field_name("imports") else {
        return HashMap::new();
    };
    let own_module = root
        .named_children(&mut root.walk())
        .find(|node| node.kind() == "header")
        .and_then(|header| field(header, "module", src))
        .unwrap_or("Main");
    let mut cursor = imports.walk();
    let mut result = HashMap::new();
    for declaration in imports.children_by_field_name("import", &mut cursor) {
        let Some(module) = field(declaration, "module", src) else {
            continue;
        };
        let alias = field(declaration, "alias", src).unwrap_or(module);
        if alias != own_module && module_name_ok(module) && module_name_ok(alias) {
            result
                .entry(alias)
                .and_modify(|slot| *slot = None)
                .or_insert_with(|| import_names(declaration, src));
        }
    }
    result
}

fn import_names<'src>(declaration: Node<'_>, src: &'src str) -> Option<ImportNames<'src>> {
    if declaration.has_error() || declaration.child_by_field_name("package").is_some() {
        return None;
    }
    let mut cursor = declaration.walk();
    let mut qualified = false;
    let mut hiding = false;
    for child in declaration.children(&mut cursor) {
        match child.kind() {
            "qualified" => qualified = true,
            "hiding" => hiding = true,
            "pragma" => return None,
            _ => {}
        }
    }
    if !qualified {
        return None;
    }
    let Some(list) = declaration.child_by_field_name("names") else {
        return Some(ImportNames::All);
    };
    let mut cursor = list.walk();
    let mut names = HashSet::new();
    for item in list.children_by_field_name("name", &mut cursor) {
        if let Some(name) = field(item, "variable", src).filter(|name| apostrophe_ident_ok(name)) {
            names.insert(name);
        } else if hiding && item.child_by_field_name("children").is_some() {
            // Child members can include callable selectors and methods.
            return None;
        }
    }
    if hiding {
        Some(ImportNames::Hiding(names))
    } else {
        Some(ImportNames::Only(names))
    }
}

fn call(
    node: Node<'_>,
    src: &str,
    qualified_imports: &HashMap<&str, Option<ImportNames<'_>>>,
) -> Option<Site> {
    let mut callee = match node.kind() {
        "apply" => node.child_by_field_name("function")?,
        "infix" => node.child_by_field_name("operator")?.named_child(0)?,
        _ => return None,
    };
    if node.kind() == "apply"
        && node.parent().is_some_and(|parent| {
            parent.kind() == "apply" && parent.child_by_field_name("function") == Some(node)
        })
    {
        return None;
    }
    for _ in 0..128 {
        callee = match callee.kind() {
            "apply" => callee.child_by_field_name("function")?,
            "parens" => callee.child_by_field_name("expression")?,
            _ => break,
        };
    }
    let (name, module) = match callee.kind() {
        "variable" => (callee, ""),
        "qualified" => {
            let name = callee.child_by_field_name("id")?;
            if name.kind() != "variable" {
                return None;
            }
            (name, field(callee, "module", src)?.trim_end_matches('.'))
        }
        _ => return None,
    };
    let ident = text(name, src);
    if !apostrophe_ident_ok(ident) || !visible(node, ident, module.is_empty(), src) {
        return None;
    }
    let mut site = site(ident, module, line(name), col(name))?;
    if qualified_imports
        .get(module)
        .and_then(Option::as_ref)
        .is_some_and(|names| match names {
            ImportNames::All => true,
            ImportNames::Only(names) => names.contains(ident),
            ImportNames::Hiding(names) => !names.contains(ident),
        })
    {
        site.inference = Some(QUALIFIED_IMPORT.into());
    }
    Some(site)
}

struct Module {
    file: i64,
    exports: Option<HashSet<String>>,
}

#[derive(Default)]
pub(super) struct Modules {
    modules: HashMap<String, Option<Module>>,
    imports: HashMap<PathBuf, HashMap<String, Option<String>>>,
}

impl Modules {
    pub(super) fn add_module(&mut self, file: i64, qualified: &str, signature: &str) {
        let name = qualified.replace("::", ".");
        let Some(export_list) = signature
            .strip_prefix("module ")
            .and_then(|signature| signature.strip_prefix(&name))
            .and_then(|signature| signature.strip_suffix(" where"))
        else {
            return;
        };
        let exports = if export_list.is_empty() {
            None
        } else {
            let Some(names) = export_list
                .strip_prefix(" (")
                .and_then(|list| list.strip_suffix(')'))
            else {
                return;
            };
            Some(
                names
                    .split(", ")
                    .filter(|name| apostrophe_ident_ok(name))
                    .map(str::to_owned)
                    .collect(),
            )
        };
        self.modules
            .entry(name)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(Module { file, exports }));
    }

    pub(super) fn add_import(&mut self, source: &Path, import: &Import) {
        self.imports
            .entry(source.to_owned())
            .or_default()
            .entry(import.local.clone())
            .and_modify(|slot| {
                if slot.as_deref() != Some(&import.module) {
                    *slot = None;
                }
            })
            .or_insert_with(|| Some(import.module.clone()));
    }

    pub(super) fn imported_file(
        &self,
        source: &Path,
        caller: i64,
        alias: &str,
        name: &str,
    ) -> Option<i64> {
        let imported = self.imports.get(source)?.get(alias)?.as_ref()?;
        let module = self.modules.get(imported)?.as_ref()?;
        if module.file == caller
            || module
                .exports
                .as_ref()
                .is_some_and(|names| !names.contains(name))
        {
            return None;
        }
        Some(module.file)
    }
}

fn visible(node: Node<'_>, name: &str, unqualified: bool, src: &str) -> bool {
    let mut parent = node.parent();
    for _ in 0..128 {
        let Some(scope) = parent else { return false };
        match scope.kind() {
            "function" | "bind" if scope.parent().is_some_and(|p| p.kind() == "declarations") => {
                return !unqualified
                    || !binds(scope.child_by_field_name("patterns"), name, src)
                        && !binds(scope.child_by_field_name("binds"), name, src);
            }
            "function" | "bind" => return false,
            "lambda" | "alternative" | "let_in" if unqualified => {
                if ["patterns", "pattern", "binds"]
                    .iter()
                    .any(|field| binds(scope.child_by_field_name(field), name, src))
                {
                    return false;
                }
            }
            // Pattern guards and do blocks can introduce bindings used later.
            "do" | "guards" | "list_comprehension" if unqualified => return false,
            _ => {}
        }
        parent = scope.parent();
    }
    false
}

fn binds(node: Option<Node<'_>>, name: &str, src: &str) -> bool {
    node.is_some_and(|node| {
        let raw = text(node, src);
        raw.len() > 4096
            || raw
                .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '\''))
                .any(|word| word == name)
    })
}

type Signatures<'a> = HashMap<&'a str, Option<Node<'a>>>;

fn signatures<'a>(root: Node<'a>, src: &'a str) -> Signatures<'a> {
    let Some(declarations) = root.child_by_field_name("declarations") else {
        return HashMap::new();
    };
    let mut result = HashMap::new();
    let mut cursor = declarations.walk();
    for signature in declarations
        .named_children(&mut cursor)
        .filter(|node| node.kind() == "signature")
    {
        let Some(ty) = signature.child_by_field_name("type") else {
            continue;
        };
        let mut add = |node| {
            result
                .entry(text(node, src))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(ty));
        };
        if let Some(name) = signature.child_by_field_name("name") {
            add(name);
        } else if let Some(names) = signature.child_by_field_name("names") {
            let mut cursor = names.walk();
            for name in names.children_by_field_name("name", &mut cursor) {
                add(name);
            }
        }
    }
    result
}

fn type_uses(node: Node<'_>, src: &str, signatures: &Signatures<'_>) -> Vec<(Site, TypeRelation)> {
    let mut sites = Vec::new();
    match node.kind() {
        "function" | "bind" if node.parent().is_some_and(|p| p.kind() == "declarations") => {
            let Some(mut ty) = field(node, "name", src)
                .and_then(|name| signatures.get(name))
                .copied()
                .flatten()
            else {
                return sites;
            };
            for _ in 0..128 {
                match ty.kind() {
                    "forall" | "context" => {
                        if let Some(context) = ty.child_by_field_name("context") {
                            collect_types(context, src, TypeRelation::Uses, &mut sites);
                        }
                        let Some(inner) = ty.child_by_field_name("type") else {
                            break;
                        };
                        ty = inner;
                    }
                    "function" => {
                        if let Some(parameter) = ty.child_by_field_name("parameter") {
                            collect_types(parameter, src, TypeRelation::Parameter, &mut sites);
                        }
                        let Some(result) = ty.child_by_field_name("result") else {
                            break;
                        };
                        ty = result;
                    }
                    _ => {
                        collect_types(ty, src, TypeRelation::Return, &mut sites);
                        break;
                    }
                }
            }
        }
        "field" | "type_synonym" => {
            if let Some(ty) = node.child_by_field_name("type") {
                collect_types(ty, src, TypeRelation::Uses, &mut sites);
            }
        }
        "prefix"
            if node
                .parent()
                .is_some_and(|p| p.kind() == "data_constructor") =>
        {
            let mut cursor = node.walk();
            for ty in node.children_by_field_name("field", &mut cursor) {
                collect_types(ty, src, TypeRelation::Uses, &mut sites);
            }
        }
        _ => {}
    }
    sites
}

fn collect_types(
    root: Node<'_>,
    src: &str,
    relation: TypeRelation,
    sites: &mut Vec<(Site, TypeRelation)>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if sites.len() >= 256 {
            break;
        }
        let candidate = match node.kind() {
            "name" => Some((node, "")),
            "qualified" => node
                .child_by_field_name("id")
                .zip(field(node, "module", src))
                .map(|(id, module)| (id, module.trim_end_matches('.'))),
            _ => None,
        };
        if let Some((name, module)) = candidate {
            if name.kind() == "name"
                && apostrophe_ident_ok(text(name, src))
                && let Some(site) = site(text(name, src), module, line(name), col(name))
            {
                sites.push((site, relation));
            }
            continue;
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
}
