//! Module and arity lookup for Elixir and Erlang.
pub(super) mod elixir;
pub(super) mod erlang;

use super::{Family, walk::Def};
use crate::parse::Symbol;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

pub(super) fn supports(family: Family) -> bool {
    matches!(family, Family::Elixir | Family::Erlang)
}

pub(super) fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '?' | '!' | '@' | '.'))
}

pub(super) fn callable(name: &str, arity: usize) -> String {
    format!("{name}/{arity}")
}

pub(super) fn qualified(
    family: Family,
    node: Node,
    src: &str,
    inherited: &str,
    def: &Def,
) -> String {
    if family == Family::Elixir
        && def.kind == "module"
        && let Some(full) = elixir::module_at(node, src)
    {
        return super::qualified::in_scope(inherited, full);
    }
    let name = if def.kind == "function" {
        let arity = match family {
            Family::Elixir => elixir::function_head(node, src).map(|(_, _, arity)| arity),
            Family::Erlang => erlang::function_head(node).map(|(_, arity)| arity),
            _ => None,
        };
        arity.map_or_else(|| def.name.clone(), |arity| callable(&def.name, arity))
    } else {
        def.name.clone()
    };
    super::qualified::in_scope(inherited, &name)
}

/// Multiple clauses are one callable at a particular arity. Preserve the
/// calls, source ranges, and searchable chunks contributed by every clause.
pub(super) fn collapse_clauses(symbols: Vec<Symbol>) -> Vec<Symbol> {
    let mut combined = Vec::<Symbol>::with_capacity(symbols.len());
    let mut callables = HashMap::<String, usize>::new();
    for mut symbol in symbols {
        if symbol.kind == "function" {
            if let Some(&index) = callables.get(&symbol.qualified) {
                let first = &mut combined[index];
                first.end = first.end.max(symbol.end);
                first.calls.append(&mut symbol.calls);
                first.async_calls.append(&mut symbol.async_calls);
                first.data_flows.append(&mut symbol.data_flows);
                first.chunks.append(&mut symbol.chunks);
                first.similarity_sketch = None;
                let mut hash = blake3::Hasher::new();
                hash.update(first.body_hash.as_bytes());
                hash.update(symbol.body_hash.as_bytes());
                first.body_hash = hash.finalize().to_hex().to_string();
                continue;
            }
            callables.insert(symbol.qualified.clone(), combined.len());
        }
        combined.push(symbol);
    }
    combined
}

struct Module {
    file: i64,
    qualified: String,
    exports: HashSet<String>,
}

struct Function<T> {
    target: T,
    private: bool,
}

type Scoped<T> = HashMap<(Family, i64), HashMap<String, Option<T>>>;

pub(super) struct Index<T> {
    modules: HashMap<(Family, String), Option<Module>>,
    functions: Scoped<Function<T>>,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self {
            modules: HashMap::new(),
            functions: HashMap::new(),
        }
    }
}

impl<T: Copy> Index<T> {
    pub(super) fn add(
        &mut self,
        family: Family,
        file: i64,
        kind: &str,
        qualified: &str,
        signature: &str,
        target: T,
    ) {
        match kind {
            "module" => {
                self.modules
                    .entry((family, qualified.replace("::", ".")))
                    .and_modify(|slot| *slot = None)
                    .or_insert_with(|| {
                        Some(Module {
                            file,
                            qualified: qualified.to_owned(),
                            exports: if family == Family::Erlang {
                                erlang::exports_from_signature(signature)
                            } else {
                                HashSet::new()
                            },
                        })
                    });
            }
            "function" => {
                self.functions
                    .entry((family, file))
                    .or_default()
                    .entry(qualified.to_owned())
                    .and_modify(|slot| *slot = None)
                    .or_insert_with(|| {
                        Some(Function {
                            target,
                            private: family == Family::Elixir && elixir::is_private(signature),
                        })
                    });
            }
            _ => {}
        }
    }

    pub(super) fn resolve(
        &self,
        family: Family,
        file: i64,
        caller: &str,
        receiver: &str,
        callable: &str,
    ) -> Option<T> {
        if receiver.is_empty() {
            let owner = if caller.contains('/') {
                caller.rsplit_once("::")?.0
            } else {
                caller
            };
            let key = super::qualified::in_scope(owner, callable);
            return self
                .functions
                .get(&(family, file))?
                .get(&key)?
                .as_ref()
                .map(|entry| entry.target);
        }
        let module = self.modules.get(&(family, receiver.to_owned()))?.as_ref()?;
        if family == Family::Erlang && !module.exports.contains(callable) {
            return None;
        }
        let key = super::qualified::in_scope(&module.qualified, callable);
        let entry = self
            .functions
            .get(&(family, module.file))?
            .get(&key)?
            .as_ref()?;
        (!entry.private).then_some(entry.target)
    }
}

pub(crate) fn structural_owner<'a>(
    family: Family,
    qualified: &'a str,
    name: &str,
) -> Option<&'a str> {
    if !supports(family) {
        return None;
    }
    let (scope, suffix) = qualified.rsplit_once("::")?;
    let suffix = suffix.split_once('/').map_or(suffix, |(name, _)| name);
    (suffix.rsplit('.').next() == Some(name)).then_some(scope)
}
