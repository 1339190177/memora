//! Map snapshot navigation facts onto the SCIP protobuf and report omissions.
use anyhow::{Context, Result, bail};
use protobuf::Message;
use scip::{
    symbol::format_symbol,
    types::{
        Descriptor, Document, Index, Metadata, Occurrence, Package, PositionEncoding, Relationship,
        Symbol, SymbolInformation, SymbolRole, TextEncoding, ToolInfo, descriptor::Suffix,
        symbol_information::Kind,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    path::Path,
};

struct Endpoint<'a> {
    symbol: String,
    path: &'a str,
    symbol_index: Option<usize>,
}

#[derive(Default)]
struct Omissions<'a> {
    unsupported: BTreeMap<&'a str, usize>,
    missing_source: usize,
    missing_target: usize,
    missing_evidence: usize,
}

fn string<'a>(record: &'a Value, key: &str) -> &'a str {
    record[key].as_str().unwrap_or_default()
}

fn line(record: &Value, key: &str) -> Option<i32> {
    let line = i32::try_from(record[key].as_u64()?).ok()?;
    (line > 0).then_some(line)
}

// The graph records inclusive line spans. SCIP ranges are zero-based and
// half-open, so the end is the start of the line following the span.
fn line_range(start: i32, end: i32) -> Vec<i32> {
    vec![start - 1, 0, end.max(start), 0]
}

fn symbol_kind(kind: &str) -> (Kind, Suffix) {
    match kind {
        "function" => (Kind::Function, Suffix::Method),
        "macro" => (Kind::Macro, Suffix::Macro),
        "type" => (Kind::Type, Suffix::Type),
        "alias" => (Kind::TypeAlias, Suffix::Type),
        "enum" => (Kind::Enum, Suffix::Type),
        "trait" => (Kind::Trait, Suffix::Type),
        "interface" => (Kind::Interface, Suffix::Type),
        "field" => (Kind::Field, Suffix::Term),
        "constant" => (Kind::Constant, Suffix::Term),
        "module" => (Kind::Module, Suffix::Namespace),
        _ => (Kind::UnspecifiedKind, Suffix::Term),
    }
}

fn scip_symbol(package: &Package, id: &str, name: &str, suffix: Suffix) -> String {
    // The stable Memora ID namespace distinguishes overloads and paths even
    // when several symbols share the display name and kind.
    format_symbol(Symbol {
        scheme: "memora".into(),
        package: Some(package.clone()).into(),
        descriptors: vec![
            Descriptor {
                name: id.into(),
                suffix: Suffix::Namespace.into(),
                ..Default::default()
            },
            Descriptor {
                name: name.into(),
                suffix: suffix.into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    })
}

fn ref_role(kind: &str) -> Option<i32> {
    match kind {
        "IMPORTS" => Some(SymbolRole::Import as i32),
        "READS_FIELD" => Some(SymbolRole::ReadAccess as i32),
        "WRITES_FIELD" => Some(SymbolRole::WriteAccess as i32),
        "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS" | "EXTENDS" | "INHERITS" | "IMPLEMENTS"
        | "OVERRIDES" | "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE" | "ACCESSES" => Some(0),
        _ => None,
    }
}

fn project_version(root: &Path, commit: &str) -> Result<String> {
    const MANIFESTS: [&str; 3] = ["package.json", "Cargo.toml", "pyproject.toml"];
    let contents = if commit.is_empty() {
        let mut contents = BTreeMap::new();
        for path in MANIFESTS {
            if let Some(source) = crate::read(root, path)? {
                contents.insert(path.to_owned(), source);
            }
        }
        contents
    } else {
        let repo = crate::GitRepo::open(root.to_str().context("non-UTF-8 project path")?)?;
        let paths = repo.regular_tree_paths(commit, |path| MANIFESTS.contains(&path))?;
        repo.tree_blobs(commit, &paths)?
    };
    for path in MANIFESTS {
        let Some(source) = contents.get(path) else {
            continue;
        };
        let version = match path {
            "package.json" => serde_json::from_str::<Value>(source)
                .ok()
                .and_then(|manifest| manifest["version"].as_str().map(str::to_owned)),
            "Cargo.toml" => toml::from_str::<toml::Value>(source)
                .ok()
                .and_then(|manifest| {
                    let package = manifest.get("package")?.get("version")?;
                    if let Some(version) = package.as_str() {
                        return Some(version.to_owned());
                    }
                    package.get("workspace")?.as_bool()?.then_some(())?;
                    manifest
                        .get("workspace")?
                        .get("package")?
                        .get("version")?
                        .as_str()
                        .map(str::to_owned)
                }),
            _ => toml::from_str::<toml::Value>(source)
                .ok()
                .and_then(|manifest| {
                    manifest
                        .get("project")?
                        .get("version")?
                        .as_str()
                        .map(str::to_owned)
                }),
        };
        if let Some(version) = version
            && version.len() <= 128
            && !version.is_empty()
            && version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".+-_!".contains(&c))
        {
            return Ok(version);
        }
    }
    Ok("0".into())
}

pub(crate) fn write(records: &[Value], mut output: impl Write) -> Result<Value> {
    let [header, body @ .., summary] = records else {
        bail!("SCIP snapshot requires a header and summary");
    };
    let root = string(header, "project");
    let project_root = url::Url::from_directory_path(Path::new(root))
        .map_err(|()| anyhow::anyhow!("SCIP project root must be an absolute path"))?;
    let package = Package {
        manager: "local".into(),
        name: format!("memora-{}", blake3::hash(root.as_bytes()).to_hex()),
        version: project_version(Path::new(root), string(header, "revision"))?,
        ..Default::default()
    };
    let mut documents = BTreeMap::<&str, Document>::new();
    let mut endpoints = HashMap::<&str, Endpoint<'_>>::new();
    let mut external_symbols = Vec::new();

    for file in body.iter().filter(|record| record["record_type"] == "file") {
        let path = string(file, "path");
        documents.insert(
            path,
            Document {
                relative_path: path.into(),
                language: string(file, "language").into(),
                position_encoding: PositionEncoding::UTF8CodeUnitOffsetFromLineStart.into(),
                ..Default::default()
            },
        );
    }
    let mut unlocated_symbols = 0;
    let mut emitted_definitions = 0;
    for record in body {
        let kind = string(record, "kind");
        let id = string(record, "id");
        match string(record, "record_type") {
            "symbol" => {
                let path = string(record, "path");
                let (Some(doc), Some(start)) = (documents.get_mut(path), line(record, "start"))
                else {
                    unlocated_symbols += 1;
                    continue;
                };
                let name = string(record, "name");
                let (kind, suffix) = symbol_kind(kind);
                let symbol = scip_symbol(&package, id, name, suffix);
                let end = line(record, "end").unwrap_or(start);
                let mut roles = SymbolRole::Definition as i32;
                if record["is_test"] == true {
                    roles |= SymbolRole::Test as i32;
                }
                doc.occurrences.push(Occurrence {
                    range: line_range(start, start),
                    enclosing_range: line_range(start, end),
                    symbol: symbol.clone(),
                    symbol_roles: roles,
                    ..Default::default()
                });
                let symbol_index = doc.symbols.len();
                doc.symbols.push(SymbolInformation {
                    symbol: symbol.clone(),
                    kind: kind.into(),
                    display_name: name.into(),
                    ..Default::default()
                });
                endpoints.insert(
                    id,
                    Endpoint {
                        symbol,
                        path,
                        symbol_index: Some(symbol_index),
                    },
                );
                emitted_definitions += 1;
            }
            "external" if !endpoints.contains_key(id) => {
                let name = string(record, "value");
                let symbol = scip_symbol(&package, id, name, Suffix::Term);
                external_symbols.push(SymbolInformation {
                    symbol: symbol.clone(),
                    display_name: name.into(),
                    ..Default::default()
                });
                endpoints.insert(
                    id,
                    Endpoint {
                        symbol,
                        path: "",
                        symbol_index: None,
                    },
                );
            }
            _ => {}
        }
    }

    let mut omissions = Omissions::default();
    for edge in body
        .iter()
        .filter(|record| record["record_type"] == "relation")
    {
        let kind = string(edge, "type");
        let from_id = string(edge, "from_id");
        let to_id = string(edge, "to_id");
        let from = endpoints.get(from_id);
        let to = endpoints.get(to_id);
        if kind == "DEFINES" {
            if to.is_none_or(|target| from_id.strip_prefix("file:") != Some(target.path)) {
                *omissions.unsupported.entry(kind).or_default() += 1;
            }
            continue;
        }
        if kind == "CONTAINS" {
            if let (Some(source), Some(target)) = (from, to)
                && target.path == source.path
                && let Some(index) = target.symbol_index
            {
                documents
                    .get_mut(target.path)
                    .expect("target document")
                    .symbols[index]
                    .enclosing_symbol
                    .clone_from(&source.symbol);
            } else {
                *omissions.unsupported.entry(kind).or_default() += 1;
            }
            continue;
        }
        let Some(roles) = ref_role(kind) else {
            *omissions.unsupported.entry(kind).or_default() += 1;
            continue;
        };
        let source_path = from
            .map(|node| node.path)
            .or_else(|| from_id.strip_prefix("file:"));
        let Some(doc) = source_path.and_then(|path| documents.get_mut(path)) else {
            omissions.missing_source += 1;
            continue;
        };
        let Some(target) = to else {
            omissions.missing_target += 1;
            continue;
        };
        if matches!(kind, "IMPLEMENTS" | "INHERITS" | "EXTENDS" | "OVERRIDES")
            && let Some(source_index) = from.and_then(|source| source.symbol_index)
        {
            doc.symbols[source_index].relationships.push(Relationship {
                symbol: target.symbol.clone(),
                is_implementation: true,
                is_reference: kind == "OVERRIDES",
                ..Default::default()
            });
        }
        let Some(line) = line(edge, "line") else {
            omissions.missing_evidence += 1;
            continue;
        };
        doc.occurrences.push(Occurrence {
            range: line_range(line, line),
            symbol: target.symbol.clone(),
            symbol_roles: roles,
            ..Default::default()
        });
    }

    let mut emitted_references = 0;
    let mut emitted_implementations = 0;
    for doc in documents.values_mut() {
        doc.occurrences.sort_unstable_by(|a, b| {
            (&a.range, &a.symbol, a.symbol_roles).cmp(&(&b.range, &b.symbol, b.symbol_roles))
        });
        doc.occurrences.dedup();
        emitted_references += doc
            .occurrences
            .iter()
            .filter(|occ| occ.symbol_roles & SymbolRole::Definition as i32 == 0)
            .count();
        doc.symbols.sort_unstable_by(|a, b| a.symbol.cmp(&b.symbol));
        for symbol in &mut doc.symbols {
            symbol.relationships.sort_unstable_by(|a, b| {
                (&a.symbol, a.is_reference).cmp(&(&b.symbol, b.is_reference))
            });
            symbol.relationships.dedup();
            emitted_implementations += symbol.relationships.len();
        }
    }
    external_symbols.sort_unstable_by(|a, b| a.symbol.cmp(&b.symbol));

    let worktree = header["view"] == "working_tree";
    let mut arguments = vec![
        "code".into(),
        "snapshot".into(),
        "--format".into(),
        "scip".into(),
        "--profile".into(),
        string(header, "profile").into(),
    ];
    if !worktree {
        arguments.extend(["--head".into(), string(header, "revision").into()]);
    }
    let index = Index {
        metadata: Some(Metadata {
            tool_info: Some(ToolInfo {
                name: "memora".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                arguments,
                ..Default::default()
            })
            .into(),
            project_root: project_root.into(),
            text_document_encoding: TextEncoding::UTF8.into(),
            ..Default::default()
        })
        .into(),
        documents: documents.into_values().collect(),
        external_symbols,
        ..Default::default()
    };
    index
        .write_to_writer(&mut output)
        .context("write SCIP snapshot")?;

    Ok(json!({
        "record_type": "scip_omissions",
        "version": "memora-scip-omissions/v1",
        "format": "scip",
        "commit": string(header, "revision"),
        "tree": string(header, "tree"),
        "worktree_snapshot": worktree,
        "unsupported_relation_counts": omissions.unsupported,
        "missing_target_relations": omissions.missing_target,
        "missing_source_relations": omissions.missing_source,
        "missing_evidence_relations": omissions.missing_evidence,
        "unlocated_symbols": unlocated_symbols,
        "emitted_definitions": emitted_definitions,
        "emitted_references": emitted_references,
        "emitted_implementations": emitted_implementations,
        "completeness_level": summary["completeness"]["status"],
        "partial_snapshot": summary["completeness"]["status"] == "degraded",
        "partial_failure_count": summary["partial_failures"],
        "warnings": summary["warnings"],
    }))
}
