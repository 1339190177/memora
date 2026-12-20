//! Discover and extract non-Markdown project documentation with provenance.
//!
//! Markdown ingestion stays in `extract`. This module covers structured text,
//! ticket/spec records, DOCX, and PDF, and never panics on malformed files.

use crate::extract::read_project_bytes;
use anyhow::Result;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const MAX_DOC_BYTES: u64 = 4_194_304;
const MAX_TEXT_CHARS: usize = 200_000;
const MAX_STRUCTURED_BYTES: u64 = 262_144;

#[derive(Clone, Debug)]
pub struct ExtractedDoc {
    pub format: &'static str,
    pub blocks: Vec<DocBlock>,
}

#[derive(Clone, Debug)]
pub struct DocBlock {
    pub anchor: String,
    pub heading: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub enum ExtractOutcome {
    Text(ExtractedDoc),
    Skip(&'static str),
}

pub fn is_doc_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    DOC_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

pub fn collect_project_docs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for dir in DOC_DIRS {
        collect_under(&root.join(dir), root, &mut files)?;
    }
    collect_recognized(root, root, 0, &mut files)?;
    files.sort();
    files.dedup();
    Ok(files)
}

const DOC_EXTENSIONS: &[&str] = &[
    "md", "txt", "rst", "adoc", "json", "yaml", "yml", "docx", "pdf",
];
const TEXT_EXTENSIONS: &[&str] = &["txt", "rst", "adoc"];
const STRUCTURED_EXTENSIONS: &[&str] = &["json", "yaml", "yml"];
const OFFICE_EXTENSIONS: &[&str] = &["docx", "pdf"];
const DOC_DIRS: &[&str] = &[
    "docs",
    "adr",
    "adrs",
    "rfcs",
    "rfc",
    "specs",
    "spec",
    "tickets",
    "issues",
    "architecture",
    "design",
    "doc",
];
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
    "coverage",
    ".idea",
    ".tox",
    "Pods",
];
const LOCK_NAMES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "cargo.lock",
    "composer.lock",
    "poetry.lock",
    "go.sum",
    "gemfile.lock",
    "pipfile.lock",
];

fn collect_under(dir: &Path, root: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    walk(dir, root, 0, true, files)
}

fn collect_recognized(
    dir: &Path,
    root: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    walk(dir, root, depth, false, files)
}

fn walk(
    dir: &Path,
    root: &Path,
    depth: usize,
    docs_tree: bool,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    if depth > 8 || !dir.is_dir() {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip)) {
                continue;
            }
            let child_docs = docs_tree
                || DOC_DIRS
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed));
            if docs_tree || child_docs || depth < 3 {
                walk(&path, root, depth + 1, child_docs, files)?;
            }
            continue;
        }
        if !path.is_file() {
            continue;
        }
        if eligible_file(root, &path, docs_tree) {
            files.push(path);
        }
    }
    Ok(())
}

fn eligible_file(root: &Path, path: &Path, docs_tree: bool) -> bool {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if LOCK_NAMES.iter().any(|lock| name == *lock) {
        return false;
    }
    if matches!(
        name.as_str(),
        "package.json" | "tsconfig.json" | "composer.json" | "cargo.toml"
    ) && !docs_tree
    {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name);
    }
    if OFFICE_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name) || depth_from_root(root, path) <= 2;
    }
    if STRUCTURED_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name) || looks_like_schema_file(path);
    }
    false
}

fn depth_from_root(root: &Path, path: &Path) -> usize {
    path.strip_prefix(root)
        .map(|rel| rel.components().count())
        .unwrap_or(99)
}

fn recognized_name(name: &str) -> bool {
    [
        "adr", "rfc", "spec", "ticket", "issue", "design", "openapi", "swagger",
    ]
    .iter()
    .any(|token| name.contains(token))
}

fn looks_like_schema_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.len() > MAX_STRUCTURED_BYTES {
        return false;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    recognized_schema(&text)
}

pub fn extract_document(root: &Path, path: &Path) -> ExtractOutcome {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = match read_project_bytes(root, path, MAX_DOC_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return ExtractOutcome::Skip("unreadable"),
        Err(_) => return ExtractOutcome::Skip("unreadable"),
    };
    match ext.as_str() {
        "txt" => text_blocks("txt", &bytes),
        "rst" => rst_blocks(&bytes),
        "adoc" => adoc_blocks(&bytes),
        "json" => structured_blocks("json", &bytes, true),
        "yaml" | "yml" => structured_blocks("yaml", &bytes, false),
        "docx" => docx_blocks(&bytes),
        "pdf" => pdf_blocks(&bytes),
        _ => ExtractOutcome::Skip("unsupported"),
    }
}

fn text_blocks(format: &'static str, bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    ExtractOutcome::Text(ExtractedDoc {
        format,
        blocks: heading_blocks(&text, |line, _| txt_heading(line)),
    })
}

fn rst_blocks(bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut body = String::new();
    let mut start = 1usize;
    let mut section = 0usize;
    let flush = |blocks: &mut Vec<DocBlock>,
                 heading: &str,
                 body: &str,
                 _start: usize,
                 section: &mut usize| {
        if heading.is_empty() && body.trim().is_empty() {
            return;
        }
        *section += 1;
        blocks.push(DocBlock {
            anchor: format!("section:{section}"),
            heading: if heading.is_empty() {
                format!("Section {section}")
            } else {
                heading.to_string()
            },
            body: body.trim().to_string(),
        });
    };
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let next = lines.get(index + 1).copied().unwrap_or("");
        if !line.trim().is_empty() && is_rst_underline(next, line.trim().len()) {
            flush(&mut blocks, &heading, &body, start, &mut section);
            heading = line.trim().to_string();
            body.clear();
            start = index + 1;
            index += 2;
            continue;
        }
        if heading.is_empty() && body.is_empty() {
            start = index + 1;
        }
        body.push_str(line);
        body.push('\n');
        index += 1;
    }
    flush(&mut blocks, &heading, &body, start, &mut section);
    ExtractOutcome::Text(ExtractedDoc {
        format: "rst",
        blocks,
    })
}

fn is_rst_underline(line: &str, title_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= title_len.max(3)
        && trimmed
            .chars()
            .all(|c| matches!(c, '=' | '-' | '~' | '^' | '"' | '\'' | '#' | '*'))
        && trimmed
            .chars()
            .all(|c| c == trimmed.chars().next().unwrap())
}

fn adoc_blocks(bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    ExtractOutcome::Text(ExtractedDoc {
        format: "adoc",
        blocks: heading_blocks(&text, |line, _| adoc_heading(line)),
    })
}

fn heading_blocks(text: &str, heading_of: impl Fn(&str, usize) -> Option<String>) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut body = String::new();
    let mut start = 1usize;
    let mut section = 0usize;
    let flush = |blocks: &mut Vec<DocBlock>,
                 heading: &str,
                 body: &str,
                 _start: usize,
                 section: &mut usize| {
        if heading.is_empty() && body.trim().is_empty() {
            return;
        }
        *section += 1;
        blocks.push(DocBlock {
            anchor: format!("section:{section}"),
            heading: if heading.is_empty() {
                format!("Section {section}")
            } else {
                heading.to_string()
            },
            body: body.trim().to_string(),
        });
    };
    for (index, line) in text.lines().enumerate() {
        if let Some(title) = heading_of(line, index) {
            flush(&mut blocks, &heading, &body, start, &mut section);
            heading = title;
            body.clear();
            start = index + 1;
            continue;
        }
        if heading.is_empty() && body.is_empty() && line.trim().is_empty() {
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    flush(&mut blocks, &heading, &body, start, &mut section);
    if blocks.is_empty() && !text.trim().is_empty() {
        blocks.push(DocBlock {
            anchor: "section:1".into(),
            heading: clip_heading(text),
            body: text.trim().to_string(),
        });
    }
    blocks
}

fn txt_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix('#') {
        let title = rest.trim_start_matches('#').trim();
        if title.len() >= 3 {
            return Some(title.to_string());
        }
    }
    if trimmed.len() >= 3
        && trimmed.len() <= 80
        && trimmed.chars().all(|c| !c.is_lowercase())
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
    {
        return Some(trimmed.to_string());
    }
    None
}

fn adoc_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('=') {
        return None;
    }
    let title = trimmed.trim_start_matches('=').trim();
    if title.len() >= 3 {
        Some(title.to_string())
    } else {
        None
    }
}

fn structured_blocks(format: &'static str, bytes: &[u8], json: bool) -> ExtractOutcome {
    if bytes.len() as u64 > MAX_STRUCTURED_BYTES {
        return ExtractOutcome::Skip("too_large");
    }
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    let value = if json {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(value) => value,
            Err(_) => return ExtractOutcome::Skip("malformed"),
        }
    } else {
        match yaml_to_json(&text) {
            Some(value) => value,
            None => return ExtractOutcome::Skip("malformed"),
        }
    };
    if !recognized_value(&value) && !recognized_schema(&text) {
        return ExtractOutcome::Skip("unrecognized_schema");
    }
    let mut blocks = Vec::new();
    collect_records(&value, "record", &mut blocks);
    if blocks.is_empty() {
        return ExtractOutcome::Skip("empty");
    }
    ExtractOutcome::Text(ExtractedDoc { format, blocks })
}

fn recognized_schema(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "\"openapi\"",
        "openapi:",
        "\"swagger\"",
        "swagger:",
        "\"ticket\"",
        "ticket:",
        "\"adr\"",
        "\"rfc\"",
        "\"spec\"",
    ]
    .iter()
    .any(|token| lower.contains(token))
        || (lower.contains("title")
            && (lower.contains("status")
                || lower.contains("description")
                || lower.contains("kind")))
}

fn recognized_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            let keys: BTreeSet<_> = map.keys().map(|k| k.to_ascii_lowercase()).collect();
            keys.contains("openapi")
                || keys.contains("swagger")
                || keys.contains("ticket")
                || (keys.contains("title")
                    && (keys.contains("status")
                        || keys.contains("description")
                        || keys.contains("kind")
                        || keys.contains("id")))
                || map.values().any(recognized_value)
        }
        serde_json::Value::Array(items) => items.iter().any(recognized_value),
        _ => false,
    }
}

fn collect_records(value: &serde_json::Value, prefix: &str, blocks: &mut Vec<DocBlock>) {
    match value {
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_records(item, &format!("{prefix}:{}", index + 1), blocks);
            }
        }
        serde_json::Value::Object(map) => {
            let id = string_field(map, &["id", "key", "ticket", "name", "title"])
                .unwrap_or_else(|| prefix.to_string());
            let title = string_field(map, &["title", "name", "summary", "id"])
                .unwrap_or_else(|| id.clone());
            let mut body = String::new();
            for key in [
                "summary",
                "description",
                "status",
                "decision",
                "context",
                "body",
                "details",
            ] {
                if let Some(text) = string_field(map, &[key]) {
                    body.push_str(key);
                    body.push_str(": ");
                    body.push_str(&text);
                    body.push('\n');
                }
            }
            if let Some(info) = map.get("info") {
                collect_records(info, "record:info", blocks);
            }
            if title.len() >= 3 || !body.trim().is_empty() {
                blocks.push(DocBlock {
                    anchor: format!("record:{id}"),
                    heading: title,
                    body,
                });
            }
            if let Some(paths) = map.get("paths").and_then(|v| v.as_object()) {
                for (path, _) in paths.iter().take(32) {
                    blocks.push(DocBlock {
                        anchor: format!("record:path:{path}"),
                        heading: format!("API {path}"),
                        body: format!("OpenAPI path {path}"),
                    });
                }
            }
        }
        _ => {}
    }
}

fn string_field(map: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = map.get(*key) {
            if let Some(text) = value.as_str() {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
            if let Some(number) = value.as_i64() {
                return Some(number.to_string());
            }
        }
    }
    None
}

fn yaml_to_json(text: &str) -> Option<serde_json::Value> {
    let mut lines = text.lines().peekable();
    parse_yaml_value(&mut lines, 0)
}

fn parse_yaml_value<'a, I>(
    lines: &mut std::iter::Peekable<I>,
    indent: usize,
) -> Option<serde_json::Value>
where
    I: Iterator<Item = &'a str>,
{
    skip_yaml(lines);
    let line = (*lines.peek()?).to_string();
    let current = yaml_indent(&line);
    if current < indent {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.starts_with("- ") || trimmed == "-" {
        let mut items = Vec::new();
        while let Some(peek) = lines.peek() {
            let peek = peek.to_string();
            if yaml_indent(&peek) < current {
                break;
            }
            let trimmed = peek.trim();
            if !(trimmed.starts_with("- ") || trimmed == "-") {
                break;
            }
            lines.next();
            let rest = trimmed.trim_start_matches('-').trim();
            if rest.is_empty() {
                items.push(parse_yaml_value(lines, current + 1).unwrap_or(serde_json::Value::Null));
            } else if let Some((key, value)) = rest.split_once(':') {
                let mut map = serde_json::Map::new();
                map.insert(key.trim().to_string(), yaml_scalar(value.trim()));
                while let Some(next) = lines.peek() {
                    let next = next.to_string();
                    if yaml_indent(&next) <= current {
                        break;
                    }
                    lines.next();
                    if let Some((k, v)) = next.trim().split_once(':') {
                        map.insert(k.trim().to_string(), yaml_scalar(v.trim()));
                    }
                }
                items.push(serde_json::Value::Object(map));
            } else {
                items.push(yaml_scalar(rest));
            }
        }
        return Some(serde_json::Value::Array(items));
    }
    let mut map = serde_json::Map::new();
    while let Some(peek) = lines.peek() {
        let peek = peek.to_string();
        let current_indent = yaml_indent(&peek);
        if current_indent < indent {
            break;
        }
        if current_indent > indent && indent > 0 {
            break;
        }
        let trimmed = peek.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            lines.next();
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            break;
        };
        lines.next();
        let value = value.trim();
        if value.is_empty() {
            map.insert(
                key.trim().to_string(),
                parse_yaml_value(lines, current_indent + 1).unwrap_or(serde_json::Value::Null),
            );
        } else {
            map.insert(key.trim().to_string(), yaml_scalar(value));
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map))
    }
}

fn skip_yaml<'a, I>(lines: &mut std::iter::Peekable<I>)
where
    I: Iterator<Item = &'a str>,
{
    while let Some(peek) = lines.peek() {
        let trimmed = peek.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            lines.next();
        } else {
            break;
        }
    }
}

fn yaml_indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

fn yaml_scalar(value: &str) -> serde_json::Value {
    let value = value.trim().trim_matches('"').trim_matches('\'');
    if value.eq_ignore_ascii_case("true") {
        serde_json::Value::Bool(true)
    } else if value.eq_ignore_ascii_case("false") {
        serde_json::Value::Bool(false)
    } else if let Ok(number) = value.parse::<i64>() {
        serde_json::Value::Number(number.into())
    } else {
        serde_json::Value::String(value.to_string())
    }
}

fn docx_blocks(bytes: &[u8]) -> ExtractOutcome {
    let cursor = Cursor::new(bytes);
    let mut archive = match zip::ZipArchive::new(cursor) {
        Ok(archive) => archive,
        Err(_) => return ExtractOutcome::Skip("malformed"),
    };
    let mut xml = String::new();
    {
        let mut file = match archive.by_name("word/document.xml") {
            Ok(file) => file,
            Err(_) => return ExtractOutcome::Skip("malformed"),
        };
        if file.read_to_string(&mut xml).is_err() {
            return ExtractOutcome::Skip("malformed");
        }
    }
    let text = docx_text(&xml);
    if text.trim().is_empty() {
        return ExtractOutcome::Skip("empty");
    }
    ExtractOutcome::Text(ExtractedDoc {
        format: "docx",
        blocks: heading_blocks(&text, |line, _| txt_heading(line)),
    })
}

fn docx_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<w:p") {
        rest = &rest[start..];
        let end = rest.find("</w:p>").unwrap_or(rest.len());
        let para = &rest[..end];
        let mut piece = String::new();
        let mut scan = para;
        while let Some(t) = scan.find("<w:t") {
            scan = &scan[t..];
            let Some(gt) = scan.find('>') else { break };
            scan = &scan[gt + 1..];
            let Some(close) = scan.find("</w:t>") else {
                break;
            };
            piece.push_str(&xml_unescape(&scan[..close]));
            scan = &scan[close + 6..];
        }
        if !piece.trim().is_empty() {
            out.push_str(piece.trim());
            out.push('\n');
        }
        rest = if end < rest.len() {
            &rest[end + 6..]
        } else {
            ""
        };
        if out.len() > MAX_TEXT_CHARS {
            break;
        }
    }
    out
}

fn pdf_blocks(bytes: &[u8]) -> ExtractOutcome {
    if !bytes.starts_with(b"%PDF") {
        return ExtractOutcome::Skip("malformed");
    }
    if pdf_encrypted(bytes) {
        return ExtractOutcome::Skip("encrypted");
    }
    let pages = match pdf_pages(bytes) {
        Ok(pages) => pages,
        Err(_) => return ExtractOutcome::Skip("malformed"),
    };
    let mut blocks = Vec::new();
    for (index, page) in pages.into_iter().enumerate() {
        let text = page.trim();
        if text.is_empty() {
            continue;
        }
        blocks.push(DocBlock {
            anchor: format!("page:{}", index + 1),
            heading: clip_heading(text),
            body: text.to_string(),
        });
    }
    if blocks.is_empty() {
        ExtractOutcome::Skip("image_only")
    } else {
        ExtractOutcome::Text(ExtractedDoc {
            format: "pdf",
            blocks,
        })
    }
}

fn pdf_encrypted(bytes: &[u8]) -> bool {
    let window = bytes.len().min(8192);
    let head = String::from_utf8_lossy(&bytes[..window]);
    let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(window)..]);
    head.contains("/Encrypt") || tail.contains("/Encrypt")
}

fn pdf_pages(bytes: &[u8]) -> Result<Vec<String>> {
    let mut pages = Vec::new();
    let mut offset = 0;
    while let Some(rel) = find_bytes(&bytes[offset..], b"stream") {
        let start = offset + rel + 6;
        let mut data_start = start;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_rel) = find_bytes(&bytes[data_start..], b"endstream") else {
            break;
        };
        let data = &bytes[data_start..data_start + end_rel];
        let header_from = offset + rel;
        let header_start = header_from.saturating_sub(180);
        let header = String::from_utf8_lossy(&bytes[header_start..header_from]);
        let decoded = if header.contains("/FlateDecode") {
            inflate(data).unwrap_or_default()
        } else {
            data.to_vec()
        };
        let text = pdf_text_from_stream(&decoded);
        if !text.trim().is_empty() {
            pages.push(text);
        }
        offset = data_start + end_rel + 9;
        if pages.len() >= 64 {
            break;
        }
    }
    Ok(pages)
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    Some(out)
}

fn pdf_text_from_stream(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(data);
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let (literal, next) = pdf_literal(&text, i);
            out.push_str(&literal);
            i = next;
            continue;
        }
        if bytes[i] == b'T' && i + 1 < bytes.len() && (bytes[i + 1] == b'j' || bytes[i + 1] == b'J')
        {
            out.push(' ');
        }
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn pdf_literal(text: &str, start: usize) -> (String, usize) {
    let chars: Vec<char> = text[start + 1..].chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            ')' => {
                let consumed = text[start + 1..]
                    .chars()
                    .take(i + 1)
                    .map(char::len_utf8)
                    .sum::<usize>();
                return (out, start + 1 + consumed);
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    (out, text.len())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn utf8_text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.len() > MAX_TEXT_CHARS {
        Some(text.chars().take(MAX_TEXT_CHARS).collect())
    } else {
        Some(text.to_string())
    }
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn clip_heading(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| line.len() >= 3)
        .unwrap_or("Document")
        .chars()
        .take(80)
        .collect()
}

pub fn document_source(path: &str, format: &str, anchor: &str) -> String {
    if format == "md" {
        format!("doc:{path}:{anchor}")
    } else {
        format!("doc:{path}:{format}:{anchor}")
    }
}
