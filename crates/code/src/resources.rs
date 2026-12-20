//! Deterministic resource extraction for configuration and infrastructure files.
//!
//! These formats intentionally use a small, dependency-free scanner. The
//! provider records stable resource symbols and explicit references while
//! leaving full expression evaluation to a future language-specific parser.
use crate::{
    graph::Site,
    imports::Import,
    parse::{ExtractMode, Symbol, TraitImpl},
};
use anyhow::Result;
use std::{collections::BTreeSet, path::Path};

type Extracted = (Vec<Symbol>, Vec<Import>, Vec<TraitImpl>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Terraform,
    Yaml,
    Dockerfile,
}

pub(crate) fn supports(path: &Path) -> bool {
    cache_kind(path).is_some()
}

pub(crate) fn cache_kind(path: &Path) -> Option<&'static str> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let lower = name.to_ascii_lowercase();
    if name == "Dockerfile" || lower.ends_with(".dockerfile") {
        return Some("dockerfile");
    }
    match path.extension().and_then(|value| value.to_str()) {
        Some("tf" | "tfvars" | "hcl") => Some("terraform"),
        Some("yaml" | "yml") if lower == "kustomization.yaml" || lower == "kustomization.yml" => {
            Some("kustomization")
        }
        Some("yaml" | "yml") if lower == "chart.yaml" => Some("helm-chart"),
        Some("yaml" | "yml")
            if lower.contains("compose") || lower == "compose.yaml" || lower == "compose.yml" =>
        {
            Some("compose-yaml")
        }
        Some("yaml" | "yml") => Some("yaml"),
        _ => None,
    }
}

pub(crate) fn extract_path(path: &Path, src: &str, mode: ExtractMode) -> Result<Option<Extracted>> {
    let kind = if path.file_name().and_then(|value| value.to_str()) == Some("Dockerfile")
        || path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.to_ascii_lowercase().ends_with(".dockerfile"))
    {
        Some(Kind::Dockerfile)
    } else {
        match path.extension().and_then(|value| value.to_str()) {
            Some("tf" | "tfvars" | "hcl") => Some(Kind::Terraform),
            Some("yaml" | "yml") => Some(Kind::Yaml),
            _ => None,
        }
    };
    let Some(kind) = kind else {
        return Ok(None);
    };
    if src.is_empty() {
        return Ok(Some((Vec::new(), Vec::new(), Vec::new())));
    }
    let symbols = match kind {
        Kind::Terraform => terraform(path, src, mode),
        Kind::Yaml => yaml(path, src, mode),
        Kind::Dockerfile => dockerfile(path, src, mode),
    };
    Ok(Some((symbols, Vec::new(), Vec::new())))
}

fn clean_line(line: &str) -> String {
    if memora_storage::sensitive(line) {
        "[redacted]".into()
    } else {
        line.to_owned()
    }
}

fn block_body(lines: &[&str], start: usize, end: usize) -> String {
    lines[start..=end]
        .iter()
        .map(|line| clean_line(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn hash_body(body: &str) -> String {
    blake3::hash(body.as_bytes()).to_hex().to_string()
}

fn site(name: impl Into<String>, receiver: impl Into<String>, line: usize) -> Site {
    Site {
        name: name.into(),
        receiver: receiver.into(),
        line,
        col: 1,
        inference: None,
        inferred_type: None,
        returned: false,
    }
}

struct SymbolSpec {
    name: String,
    qualified: String,
    kind: String,
    start: usize,
    end: usize,
    body: String,
    signature: String,
    dependencies: Vec<Site>,
}

fn symbol(mode: ExtractMode, spec: SymbolSpec) -> Symbol {
    let SymbolSpec {
        name,
        qualified,
        kind,
        start,
        end,
        body,
        signature,
        dependencies,
    } = spec;
    let mut resource_depends_on = BTreeSet::new();
    resource_depends_on.extend(dependencies);
    Symbol {
        behavior: String::new(),
        facts: Vec::new(),
        flow: Default::default(),
        name,
        qualified,
        kind,
        start,
        end,
        chunks: if mode.chunks() {
            crate::chunk::resource(&body, start)
        } else {
            Vec::new()
        },
        is_test: false,
        http: Default::default(),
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
        resource_depends_on,
        tests: BTreeSet::new(),
        signature,
        body_hash: hash_body(&body),
        similarity_sketch: None,
    }
}

fn quoted(line: &str) -> Vec<String> {
    line.split('"')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, value)| value.to_owned())
        .collect()
}

fn terraform(path: &Path, src: &str, mode: ExtractMode) -> Vec<Symbol> {
    let lines = src.lines().collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim_start();
        let Some(keyword) = [
            "resource",
            "data",
            "module",
            "variable",
            "output",
            "provider",
            "terraform",
            "locals",
        ]
        .iter()
        .find(|candidate| trimmed.starts_with(&format!("{candidate} "))) else {
            index += 1;
            continue;
        };
        let labels = quoted(trimmed);
        let first = labels.first().cloned().unwrap_or_else(|| {
            trimmed
                .split_whitespace()
                .nth(1)
                .unwrap_or("block")
                .trim_matches('{')
                .to_owned()
        });
        let second = labels.get(1).cloned();
        let name = second.clone().unwrap_or_else(|| first.clone());
        let qualified = match (*keyword, second.as_deref()) {
            ("resource" | "data", Some(label)) => {
                format!("terraform.{keyword}.{first}.{label}")
            }
            (_, _) => format!("terraform.{keyword}.{name}"),
        };
        let start = index + 1;
        let mut end = index;
        let mut depth = 0isize;
        for (offset, line) in lines[index..].iter().enumerate() {
            depth += line.chars().filter(|character| *character == '{').count() as isize;
            depth -= line.chars().filter(|character| *character == '}').count() as isize;
            end = index + offset;
            if depth <= 0 && offset > 0 {
                break;
            }
        }
        let body = block_body(&lines, index, end);
        let dependencies = if mode.relations() && index < end {
            terraform_dependencies(&lines[index + 1..=end], start + 1)
        } else {
            Vec::new()
        };
        let kind = if matches!(*keyword, "resource" | "data" | "module") {
            "resource"
        } else {
            "config"
        };
        out.push(symbol(
            mode,
            SymbolSpec {
                name,
                qualified,
                kind: kind.into(),
                start,
                end: end + 1,
                body,
                signature: trimmed.trim_end_matches('{').trim().to_owned(),
                dependencies,
            },
        ));
        index = end.saturating_add(1);
    }
    if out.is_empty() && !src.trim().is_empty() {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("terraform")
            .to_owned();
        out.push(symbol(
            mode,
            SymbolSpec {
                name: name.clone(),
                qualified: format!("terraform.file.{name}"),
                kind: "config".into(),
                start: 1,
                end: lines.len().max(1),
                body: lines
                    .iter()
                    .map(|line| clean_line(line))
                    .collect::<Vec<_>>()
                    .join("\n"),
                signature: "terraform file".into(),
                dependencies: Vec::new(),
            },
        ));
    }
    out
}

fn terraform_dependencies(lines: &[&str], first_line: usize) -> Vec<Site> {
    let mut out = Vec::new();
    for (offset, line) in lines.iter().enumerate() {
        let line_number = first_line + offset;
        for token in line
            .split(|character: char| {
                !character.is_ascii_alphanumeric() && !matches!(character, '_' | '-' | '.')
            })
            .filter(|token| !token.is_empty())
        {
            let parts = token.split('.').collect::<Vec<_>>();
            if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() {
                continue;
            }
            let first = parts[0];
            let known = matches!(
                first,
                "module" | "var" | "local" | "data" | "terraform" | "output" | "each" | "count"
            ) || first.contains('_');
            if !known || matches!(first, "http" | "https" | "registry") {
                continue;
            }
            let value = format!("{}.{}", parts[0], parts[1]);
            if !out
                .iter()
                .any(|site: &Site| site.name == value && site.line == line_number)
            {
                out.push(site(value, "terraform", line_number));
            }
        }
    }
    out
}

fn yaml(path: &Path, src: &str, mode: ExtractMode) -> Vec<Symbol> {
    let lines = src.lines().collect::<Vec<_>>();
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    let lower = name.to_ascii_lowercase();
    if lower == "kustomization.yaml" || lower == "kustomization.yml" {
        return yaml_kustomization(path, &lines, mode);
    }
    if lower == "chart.yaml" {
        return yaml_chart(path, &lines, mode);
    }
    if lower.contains("compose") || lower == "compose.yaml" || lower == "compose.yml" {
        let services = yaml_compose(&lines, mode);
        if !services.is_empty() {
            return services;
        }
    }
    yaml_documents(&lines, mode)
}

fn yaml_documents(lines: &[&str], mode: ExtractMode) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut start = 0;
    for index in 0..=lines.len() {
        if index != lines.len() && lines[index].trim() != "---" {
            continue;
        }
        if start < index
            && let Some(symbol) = yaml_document(lines, start, index - 1, mode)
        {
            out.push(symbol);
        }
        start = index + 1;
    }
    out
}

fn yaml_document(lines: &[&str], start: usize, end: usize, mode: ExtractMode) -> Option<Symbol> {
    let mut api_version = None;
    let mut kind = None;
    let mut metadata_name = None;
    let mut namespace = None;
    let mut metadata_indent = None;
    for line in &lines[start..=end] {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("apiVersion:") {
            api_version = Some(value.trim().trim_matches(['\'', '"']).to_owned());
        } else if let Some(value) = trimmed.strip_prefix("kind:") {
            kind = Some(value.trim().trim_matches(['\'', '"']).to_owned());
        } else if trimmed == "metadata:" {
            metadata_indent = Some(line.len() - line.trim_start().len());
        } else if let Some(indent) = metadata_indent {
            let current_indent = line.len() - line.trim_start().len();
            if current_indent <= indent {
                metadata_indent = None;
            } else if current_indent == indent + 2 {
                if let Some(value) = trimmed.strip_prefix("name:") {
                    metadata_name = Some(value.trim().trim_matches(['\'', '"']).to_owned());
                } else if let Some(value) = trimmed.strip_prefix("namespace:") {
                    namespace = Some(value.trim().trim_matches(['\'', '"']).to_owned());
                }
            }
        }
    }
    let (Some(api_version), Some(kind), Some(name)) = (api_version, kind, metadata_name) else {
        return None;
    };
    if name.is_empty() || kind.is_empty() {
        return None;
    }
    let namespace = namespace.filter(|value| !value.is_empty());
    let scope = namespace.clone().unwrap_or_else(|| "default".into());
    let qualified = format!("kubernetes:{scope}/{kind}/{name}");
    let body = block_body(lines, start, end);
    let dependencies = if mode.relations() {
        yaml_dependencies(lines, start, end, &kind, &name)
    } else {
        Vec::new()
    };
    Some(symbol(
        mode,
        SymbolSpec {
            name,
            qualified,
            kind: "resource".into(),
            start: start + 1,
            end: end + 1,
            body,
            signature: format!("{api_version} {kind}"),
            dependencies,
        },
    ))
}

fn yaml_dependencies(
    lines: &[&str],
    start: usize,
    end: usize,
    _kind: &str,
    own_name: &str,
) -> Vec<Site> {
    let keys = [
        "serviceName",
        "serviceAccountName",
        "configMap",
        "configMapName",
        "secretName",
        "persistentVolumeClaim",
        "claimName",
        "roleRef",
        "namespace",
        "service",
        "targetService",
    ];
    let mut out = Vec::new();
    let mut reference_indent = None;
    for (offset, line) in lines[start..=end].iter().enumerate() {
        let trimmed = line.trim().trim_start_matches('-').trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(base) = reference_indent
            && indent <= base
        {
            reference_indent = None;
        }
        if trimmed.ends_with("Ref:") || trimmed.ends_with("Reference:") {
            reference_indent = Some(indent);
            continue;
        }
        let Some((key, raw)) = trimmed.split_once(':') else {
            continue;
        };
        if key == "name" && reference_indent.is_some() {
            let value = raw
                .split('#')
                .next()
                .unwrap_or(raw)
                .trim()
                .trim_matches(['\'', '"']);
            if !value.is_empty() {
                out.push(site(value, "reference", start + offset + 1));
            }
            continue;
        }
        if key == "name" || key == "metadata" || !keys.contains(&key.trim()) {
            continue;
        }
        let value = raw
            .split('#')
            .next()
            .unwrap_or(raw)
            .trim()
            .trim_matches(['\'', '"'])
            .trim_start_matches("{{")
            .trim_end_matches("}}")
            .trim();
        if value.is_empty() || value.contains(['{', '}', '$']) || value == own_name {
            continue;
        }
        out.push(site(value, key.trim(), start + offset + 1));
    }
    out
}

fn yaml_compose(lines: &[&str], mode: ExtractMode) -> Vec<Symbol> {
    let mut services_indent = None;
    let mut services = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if trimmed == "services:" {
            services_indent = Some(indent);
            continue;
        }
        let Some(base) = services_indent else {
            continue;
        };
        if indent <= base {
            services_indent = None;
            continue;
        }
        if indent == base + 2 && trimmed.ends_with(':') && !trimmed.starts_with('-') {
            services.push((trimmed.trim_end_matches(':').to_owned(), index));
        }
    }
    let mut out = Vec::new();
    for (position, (service, start)) in services.iter().enumerate() {
        let end = services
            .get(position + 1)
            .map(|(_, next)| next.saturating_sub(1))
            .unwrap_or_else(|| lines.len().saturating_sub(1));
        let body = block_body(lines, *start, end);
        let dependencies = if mode.relations() {
            compose_dependencies(lines, *start, end)
        } else {
            Vec::new()
        };
        out.push(symbol(
            mode,
            SymbolSpec {
                name: service.clone(),
                qualified: format!("compose.service.{service}"),
                kind: "resource".into(),
                start: start + 1,
                end: end + 1,
                body,
                signature: "compose service".into(),
                dependencies,
            },
        ));
    }
    out
}

fn compose_dependencies(lines: &[&str], start: usize, end: usize) -> Vec<Site> {
    let mut out = Vec::new();
    let mut active = false;
    for (offset, line) in lines[start..=end].iter().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if trimmed == "depends_on:" {
            active = true;
            continue;
        }
        if active && !trimmed.starts_with('-') && !trimmed.contains(':') {
            active = false;
        }
        if active {
            let value = trimmed
                .trim_start_matches('-')
                .trim()
                .trim_matches(['[', ']', '\'', '"']);
            if !value.is_empty() && indent > 0 {
                for item in value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                {
                    out.push(site(
                        format!("compose.service.{item}"),
                        "depends_on",
                        start + offset + 1,
                    ));
                }
            }
        }
    }
    out
}

fn yaml_kustomization(path: &Path, lines: &[&str], mode: ExtractMode) -> Vec<Symbol> {
    let name = path.to_string_lossy();
    let mut dependencies = Vec::new();
    let mut active = false;
    for (index, line) in
        lines
            .iter()
            .enumerate()
            .take(if mode.relations() { lines.len() } else { 0 })
    {
        let trimmed = line.trim();
        if matches!(trimmed, "resources:" | "bases:" | "components:") {
            active = true;
            continue;
        }
        if active && trimmed.ends_with(':') && !trimmed.starts_with('-') {
            active = false;
        }
        if active {
            let value = trimmed
                .trim_start_matches('-')
                .trim()
                .trim_matches(['\'', '"']);
            if !value.is_empty() {
                dependencies.push(site(format!("kustomize:{value}"), "resource", index + 1));
            }
        }
    }
    Some(symbol(
        mode,
        SymbolSpec {
            name: "kustomization".into(),
            qualified: format!("kustomize:{name}"),
            kind: "config".into(),
            start: 1,
            end: lines.len().max(1),
            body: block_body(lines, 0, lines.len().saturating_sub(1)),
            signature: "kustomization".into(),
            dependencies,
        },
    ))
    .into_iter()
    .collect()
}

fn yaml_chart(path: &Path, lines: &[&str], mode: ExtractMode) -> Vec<Symbol> {
    let name = path.to_string_lossy();
    vec![symbol(
        mode,
        SymbolSpec {
            name: "chart".into(),
            qualified: format!("helm:chart:{name}"),
            kind: "config".into(),
            start: 1,
            end: lines.len().max(1),
            body: block_body(lines, 0, lines.len().saturating_sub(1)),
            signature: "helm chart".into(),
            dependencies: Vec::new(),
        },
    )]
}

fn dockerfile(path: &Path, src: &str, mode: ExtractMode) -> Vec<Symbol> {
    let lines = src.lines().collect::<Vec<_>>();
    let mut dependencies = Vec::new();
    for (index, line) in
        lines
            .iter()
            .enumerate()
            .take(if mode.relations() { lines.len() } else { 0 })
    {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("FROM ") else {
            continue;
        };
        let image = rest.split_whitespace().next().unwrap_or_default();
        if !image.is_empty() {
            dependencies.push(site(format!("docker.image.{image}"), "FROM", index + 1));
        }
    }
    let path = path.to_string_lossy();
    vec![symbol(
        mode,
        SymbolSpec {
            name: "dockerfile".into(),
            qualified: format!("dockerfile:{path}"),
            kind: "resource".into(),
            start: 1,
            end: lines.len().max(1),
            body: block_body(&lines, 0, lines.len().saturating_sub(1)),
            signature: "Dockerfile".into(),
            dependencies,
        },
    )]
}
