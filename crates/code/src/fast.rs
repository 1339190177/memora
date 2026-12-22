//! Resolve only explicit call targets for fast graph exports.
use crate::{
    RevRelation, RevSymbol, RevisionGraph,
    lang::{Family, qualified, shell},
    provenance::Provenance,
    resolve::{Binding, Files, PathDeps, shallow_binding},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

type FileId = i64;
type Candidates<'a> = HashMap<&'a str, Option<&'a RevSymbol>>;
type Package<'a> = (&'a Path, &'a str);

#[derive(Default)]
struct Definitions<'a> {
    callables: Candidates<'a>,
    types: Candidates<'a>,
}

impl<'a> Definitions<'a> {
    fn add(&mut self, symbol: &'a RevSymbol) {
        let names = match symbol.kind.as_str() {
            "function" | "macro" => &mut self.callables,
            "type" | "alias" | "enum" => &mut self.types,
            _ => return,
        };
        insert(names, symbol.qualified.as_str(), symbol);
    }

    fn lookup(&self, name: &str, construct: bool) -> Option<Option<&'a RevSymbol>> {
        let names = if construct {
            &self.types
        } else {
            &self.callables
        };
        names.get(name).copied()
    }
}

fn insert<K: std::hash::Hash + Eq, V>(map: &mut HashMap<K, Option<V>>, key: K, value: V) {
    map.entry(key)
        .and_modify(|slot| *slot = None)
        .or_insert(Some(value));
}

#[derive(Default)]
struct Imports<'a> {
    bindings: HashMap<&'a str, Option<Binding>>,
    rust_modules: HashMap<&'a str, Option<Binding>>,
    targets: HashMap<(usize, &'a str), Option<FileId>>,
    shell_sources: BTreeSet<FileId>,
}

fn test_file(path: &str) -> bool {
    path.ends_with("_test.go")
}

struct Index<'a> {
    paths: Vec<&'a str>,
    file_ids: Files,
    defs: Vec<Definitions<'a>>,
    imports: Vec<Imports<'a>>,
    packages: Vec<Option<Package<'a>>>,
    package_defs: HashMap<Package<'a>, Definitions<'a>>,
    package_test_defs: HashMap<Package<'a>, Definitions<'a>>,
    jvm: crate::lang::jvm::index::Index<&'a RevSymbol>,
    python: crate::lang::python::Classes<&'a RevSymbol>,
    lexical: qualified::Index<&'a RevSymbol>,
    shell_functions: shell::Functions<&'a RevSymbol>,
    deps: PathDeps,
    callers: HashMap<&'a str, &'a RevSymbol>,
    resources: Candidates<'a>,
    hcl_targets: crate::resources::hcl::Targets<&'a RevSymbol>,
    local_resources: HashMap<(FileId, &'a str), Option<&'a RevSymbol>>,
}

impl<'a> Index<'a> {
    fn new(graph: &'a RevisionGraph) -> Self {
        let paths: Vec<_> = graph.files.keys().map(String::as_str).collect();
        let file_ids = paths
            .iter()
            .enumerate()
            .map(|(i, path)| (PathBuf::from(path), i as i64))
            .collect::<Files>();
        let mut deps = PathDeps::default();
        for (path, source) in &graph.manifests {
            deps.collect(path, source);
        }
        let packages: Vec<_> = paths
            .iter()
            .map(|&path| {
                if Family::of(Path::new(path)) != Some(Family::Go) {
                    return None;
                }
                let package = graph.parsed.get(path)?.package.as_deref()?;
                Some((Path::new(path).parent()?, package))
            })
            .collect();
        let mut importable_packages = HashMap::new();
        for (&path, package) in paths.iter().zip(&packages) {
            if let Some((dir, name)) = *package
                && !test_file(path)
            {
                let slot = importable_packages.entry(dir).or_insert(Some(name));
                if *slot != Some(name) {
                    *slot = None;
                }
            }
        }
        let imports = paths
            .iter()
            .map(|&path| {
                let mut imports = Imports::default();
                let Some(unit) = graph.parsed.get(path) else {
                    return imports;
                };
                let file = file_ids[Path::new(path)];
                for item in &unit.imports {
                    let mut bound = if item.module.is_empty() {
                        Some(Binding {
                            file,
                            original: item.original.clone(),
                        })
                    } else {
                        shallow_binding(
                            &file_ids,
                            Path::new(path),
                            &item.module,
                            &item.original,
                            &deps,
                        )
                    };
                    if path.ends_with(".go") {
                        bound = bound.filter(|binding| {
                            let target = binding.file as usize;
                            !test_file(paths[target])
                                && packages[target].is_some_and(|(dir, name)| {
                                    importable_packages.get(dir) == Some(&Some(name))
                                })
                        });
                    }
                    let target = bound
                        .as_ref()
                        .map(|b| b.file)
                        .filter(|&target| target != file);
                    if item.original == shell::TOP_LEVEL_SOURCE
                        && let Some(target) = target
                        && Family::shell(Path::new(path)).is_some()
                    {
                        imports.shell_sources.insert(target);
                    }
                    let slot = imports
                        .targets
                        .entry((item.line, &item.module))
                        .or_insert(target);
                    if *slot != target {
                        *slot = None;
                    }
                    let local = if item.original == crate::lang::go::IMPLICIT_IMPORT
                        && path.ends_with(".go")
                    {
                        target
                            .and_then(|target| packages[target as usize])
                            .map_or(item.local.as_str(), |(_, name)| name)
                    } else {
                        &item.local
                    };
                    if local != "*" {
                        let slots = if crate::resolve::rust_module_slot(
                            path,
                            &item.module,
                            &item.original,
                            local,
                        ) {
                            &mut imports.rust_modules
                        } else {
                            &mut imports.bindings
                        };
                        let slot = slots.entry(local).or_insert_with(|| bound.clone());
                        if *slot != bound {
                            *slot = None;
                        }
                    }
                }
                imports
            })
            .collect();
        let mut index = Self {
            defs: (0..paths.len()).map(|_| Definitions::default()).collect(),
            paths,
            file_ids,
            imports,
            packages,
            deps,
            package_defs: HashMap::new(),
            package_test_defs: HashMap::new(),
            jvm: Default::default(),
            python: Default::default(),
            lexical: qualified::Index::default(),
            shell_functions: shell::Functions::default(),
            callers: HashMap::new(),
            resources: HashMap::new(),
            hcl_targets: crate::resources::hcl::Targets::default(),
            local_resources: HashMap::new(),
        };
        for (path, unit) in &graph.parsed {
            let file = index.file_ids[Path::new(path)];
            if let Some(family) =
                Family::of(Path::new(path)).filter(|f| crate::lang::jvm::index::supports(*f))
                && let Some(package) = &unit.package
            {
                index.jvm.add_file(file, package, family);
                for item in &unit.imports {
                    index.jvm.add_import(file, item);
                }
            }
            for item in &unit.imports {
                index.lexical.add_import(Path::new(path), item);
            }
        }
        for symbol in &graph.symbols {
            let file = index.file_ids[Path::new(&symbol.path)];
            index.callers.insert(&symbol.id, symbol);
            index.defs[file as usize].add(symbol);
            if symbol.language == "python" {
                index
                    .python
                    .add(file, &symbol.kind, &symbol.qualified, symbol, symbol.start);
            }
            index.jvm.add(
                file,
                &symbol.kind,
                &symbol.qualified,
                &symbol.signature,
                symbol,
            );
            if symbol.kind == "function" && Family::shell(Path::new(&symbol.path)).is_some() {
                index
                    .shell_functions
                    .add(file, &symbol.name, &symbol.qualified, symbol);
            }
            if let Some(family) =
                Family::of(Path::new(&symbol.path)).filter(|family| qualified::supports(*family))
            {
                index.lexical.add(
                    qualified::Scope {
                        family,
                        file,
                        path: Path::new(&symbol.path),
                    },
                    &symbol.kind,
                    &symbol.qualified,
                    &symbol.signature,
                    symbol,
                );
            }
            if let Some(package) = index.packages[file as usize]
                && symbol.qualified == symbol.name
            {
                let definitions = if test_file(&symbol.path) {
                    &mut index.package_test_defs
                } else {
                    &mut index.package_defs
                };
                definitions.entry(package).or_default().add(symbol);
            }
            index
                .hcl_targets
                .add(Path::new(&symbol.path), &symbol.qualified, symbol);
            if matches!(symbol.kind.as_str(), "resource" | "config") {
                let mut names = vec![symbol.name.as_str(), symbol.qualified.as_str()];
                for (at, ch) in symbol.qualified.char_indices() {
                    if matches!(ch, '.' | '/') {
                        names.push(&symbol.qualified[at + 1..]);
                    }
                }
                names.sort_unstable();
                names.dedup();
                for name in names {
                    insert(&mut index.resources, name, symbol);
                    insert(&mut index.local_resources, (file, name), symbol);
                }
            }
        }
        index
    }

    fn call(&self, edge: &RevRelation) -> Option<(&RevSymbol, &'static str)> {
        let from = self.callers.get(edge.from_id.as_str())?;
        let path = Path::new(&from.path);
        let file = self.file_ids[path] as usize;
        let name = edge.call_name.as_str();
        let receiver = edge.call_receiver.as_str();
        let construct = edge.kind == "CONSTRUCTS";
        if construct && Family::of(path) == Some(Family::Python) {
            let scope = crate::lang::python::Scope {
                file: file as i64,
                caller: &from.qualified,
                line: edge.line,
            };
            return self
                .python
                .constructor(scope, receiver, name, |local| {
                    self.imports[file].bindings.get(local).map(Option::as_ref)
                })
                .map(|(target, imported)| {
                    (target, if imported { "import_resolved" } else { "exact" })
                });
        }
        let inference = Some(edge.resolution.as_str());
        let jvm_scope = crate::lang::jvm::index::Scope {
            file: file as i64,
            caller: &from.qualified,
        };
        if crate::lang::jvm::index::typed(inference) {
            return self
                .jvm
                .member(jvm_scope, receiver, name, false, inference)
                .map(|target| (target, "exact"));
        }
        if construct
            && let Some(family) = Family::of(path).filter(|f| crate::lang::jvm::index::supports(*f))
        {
            return self
                .jvm
                .constructor(jvm_scope, name, family == Family::Kotlin)
                .map(|target| (target, "exact"));
        }
        if Family::shell(path).is_some() {
            let (target, imported) = self.shell_functions.resolve(
                file as i64,
                name,
                self.imports[file].shell_sources.iter().copied(),
            )?;
            return Some((target, if imported { "import_resolved" } else { "exact" }));
        }
        if let Some(family) = Family::of(path).filter(|family| qualified::supports(*family)) {
            let target = self.lexical.resolve_call(
                qualified::Scope {
                    family,
                    file: file as i64,
                    path,
                },
                &from.qualified,
                receiver,
                name,
                construct,
                inference,
            )?;
            return Some((target, "exact"));
        }
        let owner = from.qualified.rsplit_once("::").map(|(owner, _)| owner);
        let explicit_scope = edge.resolution == "syntactic_scope";
        let local_defs = &self.defs[file];
        let imports = &self.imports[file].bindings;
        if matches!(receiver, "self" | "this" | "Self") {
            let qualified = format!("{}::{name}", owner?);
            let target = local_defs.lookup(&qualified, construct).flatten()?;
            return Some((target, "exact"));
        }
        if receiver.is_empty() && !construct {
            // A nested or same-owner definition is visible from its own scope.
            let mut scope = from.qualified.as_str();
            while !scope.is_empty() {
                let qualified = format!("{scope}::{name}");
                if let Some(target) = local_defs.lookup(&qualified, construct) {
                    return target.map(|target| (target, "exact"));
                }
                scope = scope.rsplit_once("::").map_or("", |(owner, _)| owner);
                if !matches!(from.language.as_str(), "java" | "kotlin" | "cpp")
                    && local_defs.lookup(scope, false).flatten().is_none()
                {
                    break;
                }
            }
        }
        let local = if receiver.is_empty() { name } else { receiver };
        let binding = if receiver.is_empty() {
            imports.get(local)
        } else {
            self.imports[file]
                .rust_modules
                .get(local)
                .or_else(|| imports.get(local))
        };
        if let Some(binding) = binding {
            let binding = binding.as_ref()?;
            let mut target_file = binding.file as usize;
            let mut original = binding.original.as_str();
            if original == "default" {
                let default = self.imports[target_file]
                    .bindings
                    .get("default")?
                    .as_ref()?;
                original = &default.original;
                target_file = default.file as usize;
            }
            let target = if receiver.is_empty() {
                self.defs[target_file].lookup(original, construct).flatten()
            } else if original == "*" {
                if let Some(package) = self.packages[target_file] {
                    // A Go package may declare the symbol in any of its files.
                    if !name.starts_with(char::is_uppercase) {
                        return None;
                    }
                    self.package_defs
                        .get(&package)?
                        .lookup(name, construct)
                        .flatten()
                } else {
                    self.defs[target_file].lookup(name, construct).flatten()
                }
            } else if explicit_scope || from.language == "java" {
                self.defs[target_file]
                    .lookup(&format!("{original}::{name}"), construct)
                    .flatten()
            } else {
                None
            }?;
            return Some((target, "import_resolved"));
        }
        if receiver.is_empty() {
            if let Some(package) = self.packages[file] {
                let lookup = |definitions: &HashMap<Package<'a>, Definitions<'a>>| {
                    definitions.get(&package)?.lookup(name, construct)
                };
                let production = lookup(&self.package_defs);
                let test = test_file(&from.path)
                    .then(|| lookup(&self.package_test_defs))
                    .flatten();
                let target = match (production, test) {
                    (Some(Some(target)), None) | (None, Some(Some(target))) => target,
                    _ => return None,
                };
                return Some((
                    target,
                    if target.path == from.path {
                        "exact"
                    } else {
                        "package"
                    },
                ));
            }
            if let Some(target) = local_defs.lookup(name, construct) {
                return target.map(|target| (target, "exact"));
            }
            return None;
        }
        if explicit_scope {
            if let Some(target) = local_defs.lookup(&format!("{receiver}::{name}"), construct) {
                return target.map(|target| (target, "exact"));
            }
            let binding = shallow_binding(&self.file_ids, path, receiver, "*", &self.deps)?;
            let target = self.defs[binding.file as usize]
                .lookup(name, construct)
                .flatten()?;
            return Some((target, "import_resolved"));
        }
        None
    }
}

pub(crate) fn link(graph: &mut RevisionGraph) {
    let mut relations = std::mem::take(&mut graph.relations);
    let index = Index::new(graph);
    relations.retain_mut(|edge| {
        match edge.kind.as_str() {
            "CALLS" | "CONSTRUCTS" => {
                let Some((target, resolution)) = index.call(edge) else {
                    return false;
                };
                edge.to_id.clone_from(&target.id);
                edge.resolution = resolution.into();
                edge.confidence = if resolution == "exact" { 1.0 } else { 0.9 };
                edge.provenance = Provenance::Extracted;
            }
            "IMPORTS" => {
                let Some(path) = edge.from_id.strip_prefix("file:") else {
                    return false;
                };
                let Some(module) = edge.to_id.strip_prefix("external:import:") else {
                    return false;
                };
                if module.is_empty() {
                    return false;
                }
                let file = index.file_ids[Path::new(path)] as usize;
                if let Some(Some(target)) = index.imports[file].targets.get(&(edge.line, module)) {
                    edge.to_id = format!("file:{}", index.paths[*target as usize]);
                    edge.resolution = "import_resolved".into();
                }
            }
            "RESOURCE_DEPENDS_ON" => {
                let source = index.callers[edge.from_id.as_str()];
                let path = Path::new(&source.path);
                let name = edge.call_name.as_str();
                let target = if edge.call_receiver == crate::resources::hcl::RECEIVER {
                    index.hcl_targets.resolve(path, name)
                } else {
                    let file = index.file_ids[path];
                    index
                        .local_resources
                        .get(&(file, name))
                        .or_else(|| index.resources.get(name))
                        .copied()
                        .flatten()
                };
                if let Some(target) = target {
                    edge.to_id.clone_from(&target.id);
                    edge.resolution = "resource".into();
                    edge.confidence = 0.9;
                }
            }
            "HANDLES_ROUTE" | "HANDLES_TOOL" | "CONFIGURES" => {}
            _ => return false,
        }
        true
    });
    graph.relations = relations;
}
