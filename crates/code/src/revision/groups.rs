//! Per-source adjacency summaries with canonical revision endpoints. The
//! authenticated symbol and file inventory binds numeric endpoints to a tree.
use super::RevRelation;
use crate::Provenance;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolPair {
    pub from: usize,
    pub to: usize,
    pub calls: usize,
    pub sites: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePair {
    pub from: usize,
    pub to: usize,
    pub count: usize,
    pub ambiguous: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationGroups {
    pub offset: usize,
    pub symbols: Vec<SymbolPair>,
    pub imports: Vec<FilePair>,
    pub architecture: Vec<FilePair>,
}

impl RelationGroups {
    pub(super) fn build(
        relations: &[RevRelation],
        symbols: &HashMap<&str, usize>,
        files: &HashMap<&str, usize>,
        symbol_files: &[usize],
    ) -> Self {
        let mut pairs = BTreeMap::<(usize, usize), SymbolPair>::new();
        let mut imports = BTreeMap::<(usize, usize), FilePair>::new();
        let mut architecture = BTreeMap::<(usize, usize), FilePair>::new();
        let endpoint = |id: &str| {
            id.strip_prefix("file:")
                .and_then(|path| files.get(path).copied())
                .or_else(|| symbols.get(id).map(|&index| symbol_files[index]))
        };
        for (site, relation) in relations.iter().enumerate() {
            let ambiguous = relation.provenance == Provenance::Ambiguous;
            if matches!(relation.kind.as_str(), "CALLS" | "IMPORTS")
                && let (Some(from), Some(to)) =
                    (endpoint(&relation.from_id), endpoint(&relation.to_id))
            {
                let pair = architecture.entry((from, to)).or_insert_with(|| FilePair {
                    from,
                    to,
                    ..Default::default()
                });
                pair.count += 1;
                pair.ambiguous += usize::from(ambiguous);
            }
            if relation.kind == "IMPORTS"
                && let (Some(from), Some(to)) = (
                    relation.from_id.strip_prefix("file:"),
                    relation.to_id.strip_prefix("file:"),
                )
                && let (Some(&from), Some(&to)) = (files.get(from), files.get(to))
            {
                let pair = imports.entry((from, to)).or_insert_with(|| FilePair {
                    from,
                    to,
                    ..Default::default()
                });
                pair.count += 1;
                pair.ambiguous += usize::from(ambiguous);
            }
            if !matches!(relation.kind.as_str(), "DEFINES" | "CONTAINS")
                && let (Some(&from), Some(&to)) = (
                    symbols.get(relation.from_id.as_str()),
                    symbols.get(relation.to_id.as_str()),
                )
            {
                let pair = pairs.entry((from, to)).or_insert_with(|| SymbolPair {
                    from,
                    to,
                    ..Default::default()
                });
                pair.sites.push(site);
                if relation.kind == "CALLS" {
                    pair.calls += 1;
                }
            }
        }
        Self {
            offset: 0,
            symbols: pairs.into_values().collect(),
            imports: imports.into_values().collect(),
            architecture: architecture.into_values().collect(),
        }
    }

    pub(crate) fn valid(&self, relations: usize, symbols: usize, files: usize) -> bool {
        self.offset <= relations
            && self.symbols.iter().all(|pair| {
                pair.from < symbols
                    && pair.to < symbols
                    && pair.calls <= pair.sites.len()
                    && pair.sites.iter().all(|i| {
                        self.offset
                            .checked_add(*i)
                            .is_some_and(|site| site < relations)
                    })
            })
            && self
                .imports
                .iter()
                .chain(&self.architecture)
                .all(|pair| pair.from < files && pair.to < files && pair.ambiguous <= pair.count)
    }
}
