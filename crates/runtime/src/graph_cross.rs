//! Persisted links between registered projects that share one SQLite database.

use crate::graph::{self, table_exists};
use anyhow::Result;
use memora_memory::store::SCOPED;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_PROJECTS: usize = 32;
const MAX_SHARED: usize = 64;
const GENERIC_SYMBOLS: &[&str] = &[
    "main", "new", "init", "test", "tests", "default", "from", "into", "clone", "eq",
];

pub fn link_registered(db: &Connection, now: i64) -> Result<usize> {
    graph::ensure_schema(db)?;
    let projects = registered_projects(db)?;
    db.execute("DELETE FROM graph_cross_edge", [])?;
    if projects.len() < 2 {
        return Ok(0);
    }
    let mut manifests = BTreeMap::new();
    for project in &projects {
        manifests.insert(project.clone(), read_manifest(Path::new(project)));
    }
    let mut written = 0usize;
    for (index, left) in projects.iter().enumerate() {
        for right in projects.iter().skip(index + 1) {
            written += link_pair(db, left, right, &manifests, now)?;
        }
    }
    Ok(written)
}

pub fn registered_projects(db: &Connection) -> Result<Vec<String>> {
    let mut projects = BTreeSet::new();
    collect_column(db, "workspace", "SELECT path FROM workspace", &mut projects)?;
    collect_column(
        db,
        "memory",
        "SELECT DISTINCT project FROM memory",
        &mut projects,
    )?;
    collect_column(
        db,
        "graph_node",
        "SELECT DISTINCT project FROM graph_node",
        &mut projects,
    )?;
    collect_column(
        db,
        "knowledge_node",
        "SELECT DISTINCT project FROM knowledge_node",
        &mut projects,
    )?;
    collect_column(
        db,
        "code_file",
        "SELECT DISTINCT project FROM code_file",
        &mut projects,
    )?;
    Ok(projects.into_iter().take(MAX_PROJECTS).collect())
}

fn collect_column(
    db: &Connection,
    table: &str,
    sql: &str,
    projects: &mut BTreeSet<String>,
) -> Result<()> {
    if !table_exists(db, table)? {
        return Ok(());
    }
    let mut stmt = db.prepare(sql)?;
    for value in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let value = value?;
        if !value.is_empty() {
            projects.insert(value);
        }
    }
    Ok(())
}

#[derive(Default)]
struct Manifest {
    names: BTreeSet<String>,
    deps: BTreeSet<String>,
    path_deps: BTreeSet<PathBuf>,
    api_ids: BTreeSet<String>,
    api_refs: BTreeSet<String>,
    manifest_path: String,
}

fn read_manifest(root: &Path) -> Manifest {
    let mut manifest = Manifest {
        manifest_path: "Cargo.toml".into(),
        ..Manifest::default()
    };
    if !root.is_dir() {
        return manifest;
    }
    read_cargo(root, &mut manifest);
    read_package_json(root, &mut manifest);
    read_go_mod(root, &mut manifest);
    read_pyproject(root, &mut manifest);
    read_jvm(root, &mut manifest);
    read_api_refs(root, &mut manifest);
    if manifest.manifest_path.is_empty() {
        manifest.manifest_path = ".".into();
    }
    manifest
}

fn read_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || meta.len() > 1_048_576 {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn read_cargo(root: &Path, manifest: &mut Manifest) {
    let Some(text) = read_text(&root.join("Cargo.toml")) else {
        return;
    };
    manifest.manifest_path = "Cargo.toml".into();
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return;
    };
    if let Some(name) = value
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
    {
        manifest.names.insert(name.to_string());
    }
    collect_toml_deps(root, value.get("dependencies"), manifest);
    collect_toml_deps(root, value.get("dev-dependencies"), manifest);
    if let Some(workspace) = value.get("workspace") {
        collect_toml_deps(root, workspace.get("dependencies"), manifest);
        if let Some(members) = workspace.get("members").and_then(|m| m.as_array()) {
            for member in members {
                if let Some(path) = member.as_str() {
                    let crate_manifest = root.join(path).join("Cargo.toml");
                    if let Some(crate_text) = read_text(&crate_manifest)
                        && let Ok(crate_value) = toml::from_str::<toml::Value>(&crate_text)
                        && let Some(name) = crate_value
                            .get("package")
                            .and_then(|p| p.get("name"))
                            .and_then(|n| n.as_str())
                    {
                        manifest.names.insert(name.to_string());
                    }
                }
            }
        }
    }
}

fn collect_toml_deps(root: &Path, table: Option<&toml::Value>, manifest: &mut Manifest) {
    let Some(table) = table.and_then(|v| v.as_table()) else {
        return;
    };
    for (name, spec) in table {
        manifest.deps.insert(name.clone());
        if let Some(path) = spec.get("path").and_then(|p| p.as_str()) {
            manifest.path_deps.insert(root.join(path));
        }
        if let Some(package) = spec.get("package").and_then(|p| p.as_str()) {
            manifest.deps.insert(package.to_string());
        }
    }
}

fn read_package_json(root: &Path, manifest: &mut Manifest) {
    let Some(text) = read_text(&root.join("package.json")) else {
        return;
    };
    if !root.join("Cargo.toml").is_file() {
        manifest.manifest_path = "package.json".into();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    if let Some(name) = value.get("name").and_then(|n| n.as_str()) {
        manifest.names.insert(name.to_string());
    }
    for key in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(deps) = value.get(key).and_then(|d| d.as_object()) {
            for (name, spec) in deps {
                manifest.deps.insert(name.clone());
                if let Some(path) = spec.as_str().and_then(|s| s.strip_prefix("file:")) {
                    manifest.path_deps.insert(root.join(path));
                }
            }
        }
    }
}

fn read_go_mod(root: &Path, manifest: &mut Manifest) {
    let Some(text) = read_text(&root.join("go.mod")) else {
        return;
    };
    if !root.join("Cargo.toml").is_file() && !root.join("package.json").is_file() {
        manifest.manifest_path = "go.mod".into();
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(module) = trimmed.strip_prefix("module ") {
            manifest.names.insert(module.trim().to_string());
        }
        if let Some(require) = trimmed.strip_prefix("require ") {
            if let Some(name) = require.split_whitespace().next() {
                manifest.deps.insert(name.to_string());
            }
        } else if trimmed.contains('/')
            && !trimmed.starts_with("//")
            && !trimmed.starts_with("go ")
            && let Some(name) = trimmed.split_whitespace().next()
            && name.contains('.')
        {
            manifest.deps.insert(name.to_string());
        }
    }
}

fn read_pyproject(root: &Path, manifest: &mut Manifest) {
    let Some(text) = read_text(&root.join("pyproject.toml")) else {
        return;
    };
    if !root.join("Cargo.toml").is_file()
        && !root.join("package.json").is_file()
        && !root.join("go.mod").is_file()
    {
        manifest.manifest_path = "pyproject.toml".into();
    }
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return;
    };
    if let Some(name) = value
        .get("project")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .or_else(|| {
            value
                .get("tool")
                .and_then(|t| t.get("poetry"))
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
        })
    {
        manifest.names.insert(name.to_string());
    }
    if let Some(deps) = value
        .get("project")
        .and_then(|p| p.get("dependencies"))
        .and_then(|d| d.as_array())
    {
        for dep in deps {
            if let Some(text) = dep.as_str() {
                let name = text
                    .split([' ', '<', '>', '=', ';', '['])
                    .next()
                    .unwrap_or(text);
                if !name.is_empty() {
                    manifest.deps.insert(name.to_string());
                }
            }
        }
    }
}

fn read_jvm(root: &Path, manifest: &mut Manifest) {
    if let Some(text) = read_text(&root.join("pom.xml")) {
        if !root.join("Cargo.toml").is_file() {
            manifest.manifest_path = "pom.xml".into();
        }
        for cap in xml_tags(&text, "artifactId") {
            if manifest.names.is_empty() {
                manifest.names.insert(cap.clone());
            } else {
                manifest.deps.insert(cap);
            }
        }
    }
    for name in ["build.gradle", "build.gradle.kts"] {
        if let Some(text) = read_text(&root.join(name)) {
            if !root.join("Cargo.toml").is_file() && !root.join("pom.xml").is_file() {
                manifest.manifest_path = name.into();
            }
            for line in text.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed
                    .strip_prefix("implementation")
                    .or_else(|| trimmed.strip_prefix("api"))
                    .or_else(|| trimmed.strip_prefix("compile"))
                {
                    for token in rest.split([' ', '\'', '"', '(', ')', ':']) {
                        if token.len() >= 2 && token.chars().any(|c| c.is_ascii_alphabetic()) {
                            manifest.deps.insert(token.to_string());
                        }
                    }
                }
            }
        }
    }
}

fn xml_tags(text: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        rest = &rest[start + open.len()..];
        if let Some(end) = rest.find(&close) {
            let value = rest[..end].trim();
            if !value.is_empty() {
                out.push(value.to_string());
            }
            rest = &rest[end + close.len()..];
        } else {
            break;
        }
    }
    out
}

fn read_api_refs(root: &Path, manifest: &mut Manifest) {
    for name in [
        "openapi.json",
        "openapi.yaml",
        "openapi.yml",
        "swagger.json",
        "swagger.yaml",
        "swagger.yml",
    ] {
        if let Some(text) = read_text(&root.join(name)) {
            if let Some(title) = openapi_title(&text) {
                insert_api_id(manifest, &title);
            }
            collect_api_refs_from_text(&text, manifest);
        }
    }
    collect_schema_ids(root, 0, manifest);
}

fn openapi_title(text: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(title) = value
            .get("info")
            .and_then(|i| i.get("title"))
            .and_then(|t| t.as_str())
    {
        return Some(title.to_string());
    }
    let mut in_info = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "info:" || trimmed.starts_with("info:") {
            in_info = true;
            continue;
        }
        if in_info {
            if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.ends_with(':') {
                break;
            }
            if let Some(title) = trimmed.strip_prefix("title:") {
                let title = title.trim().trim_matches('"').trim_matches('\'');
                if !title.is_empty() {
                    return Some(title.to_string());
                }
            }
        }
    }
    None
}

fn insert_api_id(manifest: &mut Manifest, value: &str) {
    let trimmed = value.trim();
    if trimmed.len() < 4 || generic_api_token(trimmed) {
        return;
    }
    manifest.api_ids.insert(trimmed.to_string());
}

fn generic_api_token(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "openapi.yaml"
            | "openapi.yml"
            | "openapi.json"
            | "swagger.yaml"
            | "swagger.yml"
            | "swagger.json"
            | "schema.graphql"
            | "schema.gql"
            | "api"
            | "openapi"
            | "swagger"
            | "schema"
            | "graphql"
    )
}

fn collect_api_refs_from_text(text: &str, manifest: &mut Manifest) {
    for token in
        text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '{' | '}'))
    {
        let token = token.trim_matches(|c| matches!(c, ':' | '[' | ']' | '(' | ')'));
        if (token.contains("://")
            || token.ends_with(".proto")
            || token.ends_with(".graphql")
            || token.ends_with(".gql")
            || token.starts_with("$ref"))
            && !generic_api_token(token)
            && token.len() >= 4
            && !ignored_reference_host(token)
        {
            manifest.api_refs.insert(token.to_string());
        }
    }
}

fn collect_schema_ids(dir: &Path, depth: usize, manifest: &mut Manifest) {
    if depth > 4 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if matches!(name, ".git" | "node_modules" | "target" | "dist" | "build") {
                continue;
            }
            collect_schema_ids(&path, depth + 1, manifest);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "proto" | "graphql" | "gql") {
            continue;
        }
        if let Some(text) = read_text(&path) {
            if let Some(pkg) = text.lines().find_map(|line| {
                line.trim()
                    .strip_prefix("package ")
                    .map(|rest| rest.trim_end_matches(';').trim().to_string())
            }) {
                insert_api_id(manifest, &pkg);
            }
            for line in text.lines() {
                if let Some(import) = line.trim().strip_prefix("import ") {
                    let import = import.trim_matches(['"', ';', ' ']);
                    if !generic_api_token(import) && import.len() >= 4 {
                        manifest.api_refs.insert(import.to_string());
                    }
                }
            }
            collect_api_refs_from_text(&text, manifest);
            let _ = name;
        }
    }
}

fn link_pair(
    db: &Connection,
    left: &str,
    right: &str,
    manifests: &BTreeMap<String, Manifest>,
    now: i64,
) -> Result<usize> {
    let mut written = 0;
    let left_manifest = manifests.get(left).cloned().unwrap_or_default();
    let right_manifest = manifests.get(right).cloned().unwrap_or_default();
    if depends_on(&left_manifest, &right_manifest, right) {
        written += write_cross(
            db,
            left,
            "file",
            &left_manifest.manifest_path,
            right,
            "file",
            &right_manifest.manifest_path,
            "DEPENDS_ON",
            "extracted",
            now,
        )?;
    }
    if depends_on(&right_manifest, &left_manifest, left) {
        written += write_cross(
            db,
            right,
            "file",
            &right_manifest.manifest_path,
            left,
            "file",
            &left_manifest.manifest_path,
            "DEPENDS_ON",
            "extracted",
            now,
        )?;
    }
    if references_api(&left_manifest, &right_manifest, left, right) {
        written += write_cross(
            db,
            left,
            "file",
            &left_manifest.manifest_path,
            right,
            "file",
            &right_manifest.manifest_path,
            "REFERENCES_API",
            "extracted",
            now,
        )?;
    }
    written += link_symbols(db, left, right, now)?;
    written += link_topics(db, left, right, now)?;
    written += link_memories(db, left, right, now)?;
    Ok(written)
}

fn references_api(
    left: &Manifest,
    right: &Manifest,
    left_project: &str,
    right_project: &str,
) -> bool {
    if left
        .api_ids
        .intersection(&right.api_ids)
        .take(MAX_SHARED)
        .next()
        .is_some()
    {
        return true;
    }
    refs_mention(left, right, right_project) || refs_mention(right, left, left_project)
}

fn refs_mention(from: &Manifest, to: &Manifest, to_project: &str) -> bool {
    from.api_refs.iter().any(|reference| {
        if ignored_reference_host(reference) {
            return false;
        }
        let tokens = reference_tokens(reference);
        to.names
            .iter()
            .any(|name| specific_api_token(name) && tokens.contains(&name.to_ascii_lowercase()))
            || to
                .api_ids
                .iter()
                .any(|id| specific_api_token(id) && tokens.contains(&id.to_ascii_lowercase()))
            || project_path_token(to_project)
                .is_some_and(|token| specific_api_token(&token) && tokens.contains(&token))
    })
}

fn reference_tokens(reference: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let trimmed = reference
        .trim()
        .trim_start_matches("$ref")
        .trim_matches('#');
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    for part in without_scheme.split(['/', '?', '#', '&', '=', ':']) {
        for label in part.split('.') {
            let token = label
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .to_ascii_lowercase();
            if !token.is_empty() {
                tokens.insert(token);
            }
        }
        let token = part
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .to_ascii_lowercase();
        if !token.is_empty() {
            tokens.insert(token);
        }
    }
    tokens
}

fn project_path_token(project: &str) -> Option<String> {
    Path::new(project)
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_ascii_lowercase())
}

fn specific_api_token(value: &str) -> bool {
    let token = value.trim().to_ascii_lowercase();
    if token.len() < 5 || generic_api_token(&token) {
        return false;
    }
    !matches!(
        token.as_str(),
        "core"
            | "common"
            | "server"
            | "client"
            | "service"
            | "shared"
            | "utils"
            | "types"
            | "model"
            | "models"
            | "internal"
    )
}

fn ignored_reference_host(reference: &str) -> bool {
    let host = reference
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(reference)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "example.com"
            | "example.org"
            | "example.net"
            | "json-schema.org"
            | "localhost"
            | "127.0.0.1"
            | "w3.org"
            | "www.w3.org"
            | "openapi.org"
            | "schema.org"
            | "www.schema.org"
    ) || host.ends_with(".example.com")
        || host.ends_with(".json-schema.org")
}

fn depends_on(from: &Manifest, to: &Manifest, to_project: &str) -> bool {
    if from.deps.iter().any(|dep| to.names.contains(dep)) {
        return true;
    }
    let Ok(target) = Path::new(to_project).canonicalize() else {
        return false;
    };
    from.path_deps.iter().any(|path| {
        path.canonicalize()
            .ok()
            .is_some_and(|resolved| resolved == target)
    })
}

fn link_symbols(db: &Connection, left: &str, right: &str, now: i64) -> Result<usize> {
    if !table_exists(db, "code_symbol")? || !table_exists(db, "code_file")? {
        return Ok(0);
    }
    let left_symbols = qualified_symbols(db, left)?;
    let right_symbols = qualified_symbols(db, right)?;
    let mut written = 0;
    for (qualified, left_key) in &left_symbols {
        if let Some(right_key) = right_symbols.get(qualified) {
            written += write_cross(
                db,
                left,
                "code_symbol",
                left_key,
                right,
                "code_symbol",
                right_key,
                "SHARES_SYMBOL",
                "inferred",
                now,
            )?;
            if written >= MAX_SHARED {
                break;
            }
        }
    }
    Ok(written)
}

fn qualified_symbols(db: &Connection, project: &str) -> Result<BTreeMap<String, String>> {
    let mut stmt = db.prepare(
        "SELECT s.qualified, s.stable_id, s.name, f.path
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? ORDER BY s.qualified, s.stable_id",
    )?;
    let mut out = BTreeMap::new();
    for row in stmt.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })? {
        let (qualified, stable_id, name, path) = row?;
        if !shareable_symbol(&qualified) {
            continue;
        }
        let key = if stable_id.is_empty() {
            format!("{path}#{name}")
        } else {
            stable_id
        };
        out.entry(qualified).or_insert(key);
    }
    Ok(out)
}

fn shareable_symbol(qualified: &str) -> bool {
    let trimmed = qualified.trim();
    trimmed.len() >= 4
        && (trimmed.contains("::") || trimmed.contains('.') || trimmed.contains('/'))
        && !GENERIC_SYMBOLS
            .iter()
            .any(|name| trimmed.eq_ignore_ascii_case(name))
}

fn link_topics(db: &Connection, left: &str, right: &str, now: i64) -> Result<usize> {
    if !table_exists(db, "memory")? {
        return Ok(0);
    }
    let left_topics = active_topics(db, left, now)?;
    let right_topics = active_topics(db, right, now)?;
    let mut written = 0;
    for (topic, left_id) in left_topics {
        if let Some(right_id) = right_topics.get(&topic) {
            written += write_cross(
                db,
                left,
                "memory",
                &left_id.to_string(),
                right,
                "memory",
                &right_id.to_string(),
                "SHARES_TOPIC",
                "exact",
                now,
            )?;
        }
    }
    Ok(written)
}

fn active_topics(db: &Connection, project: &str, now: i64) -> Result<BTreeMap<String, i64>> {
    let mut stmt = db.prepare(&format!(
        "{SCOPED} SELECT id, topic FROM scoped
         WHERE status='active' AND topic IS NOT NULL AND topic!=''
         ORDER BY id"
    ))?;
    let mut out = BTreeMap::new();
    for row in stmt.query_map(params![project, now], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })? {
        let (id, topic) = row?;
        out.entry(topic).or_insert(id);
    }
    Ok(out)
}

fn link_memories(db: &Connection, left: &str, right: &str, now: i64) -> Result<usize> {
    if !table_exists(db, "memory")? {
        return Ok(0);
    }
    let left_mem = active_memory_digests(db, left, now)?;
    let right_mem = active_memory_digests(db, right, now)?;
    let mut written = 0;
    for (digest, left_id) in left_mem {
        if let Some(right_id) = right_mem.get(&digest) {
            written += write_cross(
                db,
                left,
                "memory",
                &left_id.to_string(),
                right,
                "memory",
                &right_id.to_string(),
                "SHARES_MEMORY",
                "exact",
                now,
            )?;
        }
    }
    Ok(written)
}

fn active_memory_digests(
    db: &Connection,
    project: &str,
    now: i64,
) -> Result<BTreeMap<String, i64>> {
    let mut stmt = db.prepare(&format!(
        "{SCOPED} SELECT id, content FROM scoped WHERE status='active' ORDER BY id"
    ))?;
    let mut out = BTreeMap::new();
    for row in stmt.query_map(params![project, now], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })? {
        let (id, content) = row?;
        let digest = blake3::hash(content.trim().as_bytes()).to_hex().to_string();
        out.entry(digest).or_insert(id);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn write_cross(
    db: &Connection,
    src_project: &str,
    src_kind: &str,
    src_key: &str,
    dst_project: &str,
    dst_kind: &str,
    dst_key: &str,
    kind: &str,
    provenance: &str,
    now: i64,
) -> Result<usize> {
    if src_key.is_empty() || dst_key.is_empty() {
        return Ok(0);
    }
    graph::ensure_projected_node(
        db,
        src_project,
        src_kind,
        src_key,
        src_key,
        src_key,
        "",
        now,
    )?;
    graph::ensure_projected_node(
        db,
        dst_project,
        dst_kind,
        dst_key,
        dst_key,
        dst_key,
        "",
        now,
    )?;
    db.execute(
        "INSERT INTO graph_cross_edge(
           src_project,src_kind,src_key,dst_project,dst_kind,dst_key,kind,provenance,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)
         ON CONFLICT(src_project,src_kind,src_key,dst_project,dst_kind,dst_key,kind) DO UPDATE SET
           provenance=excluded.provenance, updated_at=excluded.updated_at",
        params![
            src_project,
            src_kind,
            src_key,
            dst_project,
            dst_kind,
            dst_key,
            kind,
            provenance,
            now
        ],
    )?;
    Ok(1)
}

impl Clone for Manifest {
    fn clone(&self) -> Self {
        Self {
            names: self.names.clone(),
            deps: self.deps.clone(),
            path_deps: self.path_deps.clone(),
            api_ids: self.api_ids.clone(),
            api_refs: self.api_refs.clone(),
            manifest_path: self.manifest_path.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_canonicalize_does_not_create_path_dependency() {
        let from = Manifest {
            path_deps: [PathBuf::from("/definitely/missing/left-dep")]
                .into_iter()
                .collect(),
            ..Manifest::default()
        };
        let to = Manifest::default();
        assert!(!depends_on(&from, &to, "/definitely/missing/right-project"));
    }

    #[test]
    fn shared_directory_basename_is_not_a_dependency() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("one").join("app");
        let right = tmp.path().join("two").join("app");
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        let from = Manifest {
            path_deps: [left.join("vendor").join("app")].into_iter().collect(),
            ..Manifest::default()
        };
        assert!(!depends_on(
            &from,
            &Manifest::default(),
            right.to_str().unwrap()
        ));
    }

    #[test]
    fn generic_project_names_and_schema_hosts_do_not_create_api_refs() {
        let mut from = Manifest::default();
        from.api_refs
            .insert("https://json-schema.org/draft/2020-12/schema".into());
        from.api_refs
            .insert("https://example.com/core/service".into());
        from.api_refs
            .insert("https://docs.internal/scoreboard".into());
        let mut to = Manifest::default();
        to.names.insert("core".into());
        to.names.insert("schema".into());
        assert!(!refs_mention(&from, &to, "/tmp/core"));
        assert!(!references_api(&from, &to, "/tmp/docs", "/tmp/core"));
    }
}
