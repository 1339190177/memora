//! Conservative service-boundary and event-pattern extraction.
//!
//! These relations are intentionally evidence-backed pattern matches. They use
//! literal names and explicit framework markers, then remain external edges in
//! the graph instead of pretending that a channel or service operation is a
//! local code symbol.

use super::{ExtractMode, Symbol};
use crate::graph::Site;
use std::collections::BTreeSet;

const MAX_SITES: usize = 256;

pub(super) fn attach(src: &str, symbols: &mut [Symbol], mode: ExtractMode) {
    let lines = src.lines().collect::<Vec<_>>();
    let slice = |start: usize, end: usize| {
        let start = start.min(lines.len());
        lines[start..end.clamp(start, lines.len())].join("\n")
    };
    // Minified files can have thousands of adjacent symbols on one line.
    // Borrow the preceding result only when all sites came from this scan
    // and none used a symbol-specific fallback (even a rejected fallback).
    let mut previous: Option<&Symbol> = None;
    for symbol in symbols {
        let clean = symbol.emits.is_empty()
            && symbol.listens_on.is_empty()
            && symbol.handles_tool.is_empty()
            && symbol.handles_grpc.is_empty()
            && symbol.handles_graphql.is_empty()
            && symbol.handles_trpc.is_empty()
            && symbol.configures.is_empty()
            && symbol.resource_depends_on.is_empty();
        if clean
            && let Some(prev) = previous
            && (prev.start, prev.end) == (symbol.start, symbol.end)
        {
            symbol.emits.clone_from(&prev.emits);
            symbol.listens_on.clone_from(&prev.listens_on);
            symbol.handles_tool.clone_from(&prev.handles_tool);
            symbol.handles_grpc.clone_from(&prev.handles_grpc);
            symbol.handles_graphql.clone_from(&prev.handles_graphql);
            symbol.handles_trpc.clone_from(&prev.handles_trpc);
            symbol.configures.clone_from(&prev.configures);
            symbol
                .resource_depends_on
                .clone_from(&prev.resource_depends_on);
            continue;
        }
        let text = slice(symbol.start.saturating_sub(1), symbol.end);
        let context_start = symbol.start.saturating_sub(4);
        let context_end = context_start + symbol.end.saturating_sub(symbol.start).saturating_add(5);
        let context = slice(context_start, context_end);
        if mode.deep() {
            scan_calls(
                &text,
                symbol.start,
                &["emit", "publish", "dispatch", "broadcast"],
                "channel",
                &mut symbol.emits,
                |name| format!("channel:{name}"),
            );
            scan_calls(
                &text,
                symbol.start,
                &["on", "once", "subscribe", "addEventListener", "addListener"],
                "channel",
                &mut symbol.listens_on,
                |name| format!("channel:{name}"),
            );
        }
        let mut reusable = clean;
        let mut symbol_name = || {
            reusable = false;
            symbol.name.as_str()
        };
        scan_tool_boundaries(
            &context,
            symbol.start.saturating_sub(4),
            &mut symbol_name,
            &mut symbol.handles_tool,
        );
        if mode.deep() {
            scan_grpc_boundaries(
                &context,
                symbol.start.saturating_sub(4),
                &mut symbol_name,
                &mut symbol.handles_grpc,
            );
            scan_graphql_boundaries(
                &context,
                symbol.start.saturating_sub(4),
                &mut symbol_name,
                &mut symbol.handles_graphql,
            );
            scan_trpc_boundaries(&text, symbol.start, &mut symbol.handles_trpc);
        }
        scan_configurations(&text, symbol.start, &mut symbol.configures);
        scan_dependencies(&text, symbol.start, &mut symbol.resource_depends_on);
        previous = reusable.then_some(symbol);
    }
}

fn insert(set: &mut BTreeSet<Site>, name: String, receiver: &str, line: usize, col: usize) {
    if set.len() >= MAX_SITES || name.is_empty() || name.len() > 180 {
        return;
    }
    set.insert(Site {
        name,
        receiver: receiver.to_owned(),
        line,
        col,
        inference: None,
        inferred_type: None,
        returned: false,
    });
}

fn line_number(base: usize, text: &str, offset: usize) -> usize {
    base + text[..offset.min(text.len())]
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
}

fn column(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .rsplit_once('\n')
        .map_or(offset, |(_, tail)| tail.len())
        .saturating_add(1)
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$')
}

fn skip_space(text: &str, mut at: usize) -> usize {
    while let Some(byte) = text.as_bytes().get(at) {
        if !byte.is_ascii_whitespace() {
            break;
        }
        at += 1;
    }
    at
}

fn quoted_at(text: &str, mut at: usize) -> Option<(String, usize)> {
    at = skip_space(text, at);
    let quote = *text.as_bytes().get(at)?;
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return None;
    }
    let mut value = String::new();
    let mut index = at + 1;
    while let Some(byte) = text.as_bytes().get(index).copied() {
        index += 1;
        if byte == b'\\' {
            let escaped = *text.as_bytes().get(index)?;
            value.push(escaped as char);
            index += 1;
            continue;
        }
        if byte == quote {
            return Some((value, index));
        }
        if quote != b'`' && byte == b'\n' {
            return None;
        }
        value.push(byte as char);
    }
    None
}

fn call_literal(text: &str, at: usize) -> Option<(String, usize)> {
    let open = skip_space(text, at);
    let open = (text.as_bytes().get(open) == Some(&b'(')).then_some(open + 1)?;
    quoted_at(text, open)
}

fn scan_calls(
    text: &str,
    base: usize,
    methods: &[&str],
    receiver: &str,
    output: &mut BTreeSet<Site>,
    name: impl Fn(&str) -> String,
) {
    let lower = text.to_ascii_lowercase();
    for method in methods {
        let needle = method.to_ascii_lowercase();
        let mut from = 0;
        while let Some(relative) = lower[from..].find(&needle) {
            let at = from + relative;
            let before = at
                .checked_sub(1)
                .and_then(|i| text.as_bytes().get(i))
                .copied();
            let after = text.as_bytes().get(at + needle.len()).copied();
            if before.is_some_and(is_ident_byte) || after.is_some_and(is_ident_byte) {
                from = at + needle.len();
                continue;
            }
            let Some((value, _)) = call_literal(text, at + needle.len()) else {
                from = at + needle.len();
                continue;
            };
            if valid_name(&value) {
                insert(
                    output,
                    name(&value),
                    receiver,
                    line_number(base, text, at),
                    column(text, at),
                );
            }
            from = at + needle.len();
        }
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && !memora_storage::sensitive(value)
        && value.chars().all(|c| !c.is_control())
}

fn marker_literal(text: &str, marker: &str, from: usize) -> Option<(String, usize)> {
    let lower = text.to_ascii_lowercase();
    let marker = marker.to_ascii_lowercase();
    let at = lower[from..].find(&marker)? + from;
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let prefix = text[line_start..at].trim_start();
    if !prefix.is_empty() && !prefix.starts_with('@') && !prefix.starts_with("#[") {
        return None;
    }
    let mut cursor = at + marker.len();
    while let Some(byte) = text.as_bytes().get(cursor) {
        if *byte == b'(' || *byte == b'=' || *byte == b' ' || *byte == b'\t' {
            if *byte == b'(' {
                cursor += 1;
                break;
            }
            cursor += 1;
            continue;
        }
        break;
    }
    if let Some((value, end)) = quoted_at(text, cursor) {
        return Some((value, end));
    }
    // Object-shaped decorators such as @MessagePattern({cmd: 'sum'}).
    let rest = &text[cursor..];
    for key in ["cmd", "name", "path", "method"] {
        let Some(key_at) = rest.to_ascii_lowercase().find(key) else {
            continue;
        };
        if let Some((value, end)) = quoted_at(rest, key_at + key.len()) {
            return Some((value, cursor + end));
        }
    }
    None
}

fn scan_tool_boundaries<'a>(
    text: &str,
    base: usize,
    symbol_name: &mut impl FnMut() -> &'a str,
    output: &mut BTreeSet<Site>,
) {
    for marker in ["@tool", "#[tool", "@mcp.tool", "@server.tool"] {
        if let Some((value, at)) = marker_literal(text, marker, 0) {
            insert(
                output,
                format!(
                    "tool:{}",
                    if value.is_empty() {
                        symbol_name()
                    } else {
                        &value
                    }
                ),
                "tool",
                line_number(base, text, at),
                column(text, at),
            );
        }
    }
    scan_calls(
        text,
        base,
        &[
            "tool",
            "register_tool",
            "add_tool",
            "registerTool",
            "addTool",
        ],
        "tool",
        output,
        |name| format!("tool:{name}"),
    );
}

fn scan_grpc_boundaries<'a>(
    text: &str,
    base: usize,
    symbol_name: &mut impl FnMut() -> &'a str,
    output: &mut BTreeSet<Site>,
) {
    for marker in ["@grpcmethod", "@grpc_method", "@rpc"] {
        if let Some((value, at)) = marker_literal(text, marker, 0) {
            insert(
                output,
                format!(
                    "grpc:{}",
                    if value.is_empty() {
                        symbol_name()
                    } else {
                        &value
                    }
                ),
                "grpc",
                line_number(base, text, at),
                column(text, at),
            );
        }
    }
    for (line_index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("rpc ") else {
            continue;
        };
        let name = rest.split(['(', ' ', '\t']).next().unwrap_or_default();
        if valid_name(name) {
            insert(
                output,
                format!("grpc:{name}"),
                "grpc",
                base + line_index,
                line.find(name).unwrap_or(0) + 1,
            );
        }
    }
}

fn scan_graphql_boundaries<'a>(
    text: &str,
    base: usize,
    symbol_name: &mut impl FnMut() -> &'a str,
    output: &mut BTreeSet<Site>,
) {
    for marker in ["@query", "@mutation", "@subscription", "@resolvefield"] {
        if let Some((value, at)) = marker_literal(text, marker, 0) {
            let operation = marker.trim_start_matches('@').to_ascii_lowercase();
            let value = if value.is_empty() {
                symbol_name().to_owned()
            } else {
                value
            };
            insert(
                output,
                format!("graphql:{operation} {value}"),
                "graphql",
                line_number(base, text, at),
                column(text, at),
            );
        }
    }
    for (value, at) in string_literals(text) {
        let trimmed = value.trim_start();
        let Some(rest) = trimmed.strip_prefix(|c: char| c.is_ascii_alphabetic()) else {
            continue;
        };
        let operation = if trimmed.starts_with("query") {
            "query"
        } else if trimmed.starts_with("mutation") {
            "mutation"
        } else if trimmed.starts_with("subscription") {
            "subscription"
        } else {
            continue;
        };
        let name = rest
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .split(['{', '(', ' ', '\t', '\n'])
            .find(|value| !value.is_empty());
        let name = match name {
            Some(name) => name,
            None => symbol_name(),
        };
        if valid_name(name) {
            insert(
                output,
                format!("graphql:{operation} {name}"),
                "graphql",
                line_number(base, text, at),
                column(text, at),
            );
        }
    }
}

fn scan_trpc_boundaries(text: &str, base: usize, output: &mut BTreeSet<Site>) {
    let lower = text.to_ascii_lowercase();
    for operation in ["query", "mutation", "subscription"] {
        let mut from = 0;
        let needle = format!(".{operation}");
        while let Some(relative) = lower[from..].find(&needle) {
            let at = from + relative;
            let Some(open) = text[at + needle.len()..].find('(') else {
                break;
            };
            let before = &text[..at];
            let Some(colon) = before.rfind(':') else {
                from = at + needle.len();
                continue;
            };
            let name = before[..colon]
                .trim_end()
                .rsplit(|c: char| !is_ident_byte(c as u8))
                .next()
                .unwrap_or_default();
            let context = before[colon..].to_ascii_lowercase();
            if (context.contains("procedure") || context.contains("router")) && valid_name(name) {
                insert(
                    output,
                    format!("trpc:{operation} {name}"),
                    "trpc",
                    line_number(base, text, at),
                    column(text, at),
                );
            }
            from = at + needle.len() + open;
        }
    }
}

fn scan_configurations(text: &str, base: usize, output: &mut BTreeSet<Site>) {
    scan_calls(
        text,
        base,
        &["configure", "config", "setenv", "getenv", "from_env", "env"],
        "config",
        output,
        |name| format!("config:{name}"),
    );
    for (value, at) in string_literals(text) {
        if value.starts_with("${") || value.starts_with("ENV_") {
            insert(
                output,
                format!("config:{value}"),
                "config",
                line_number(base, text, at),
                column(text, at),
            );
        }
    }
}

fn scan_dependencies(text: &str, base: usize, output: &mut BTreeSet<Site>) {
    scan_calls(
        text,
        base,
        &[
            "dependsOn",
            "depends_on",
            "resourceRef",
            "service",
            "extends",
            "use",
        ],
        "resource",
        output,
        |name| format!("resource:{name}"),
    );
}

fn string_literals(text: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !matches!(bytes[at], b'\'' | b'"' | b'`') {
            at += 1;
            continue;
        }
        let start = at;
        if let Some((value, end)) = quoted_at(text, at) {
            out.push((value, start));
            at = end;
        } else {
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_lines_preserve_sites_and_symbol_specific_names() {
        for prefix in [
            "",
            "@tool('')\n@rpc('')\n@query('')\n",
            "const op = 'query';\n",
        ] {
            let src =
                format!("{prefix}function first(){{emit('ok')}} function second(){{emit('ok')}}");
            let mut symbols = crate::parse::extract_path_with(
                std::path::Path::new("test.js"),
                &src,
                ExtractMode::Syntax,
            )
            .unwrap()
            .symbols;
            assert_eq!(symbols.len(), 2);
            assert_eq!(symbols[0].start, symbols[1].start);
            let mut individual = symbols.clone();
            for symbol in &mut individual {
                attach(&src, std::slice::from_mut(symbol), ExtractMode::Graph);
            }
            attach(&src, &mut symbols, ExtractMode::Graph);
            assert_eq!(symbols[1].emits.len(), 2);
            for (actual, expected) in symbols.iter().zip(&individual) {
                assert_eq!(actual.emits, expected.emits);
                assert_eq!(actual.handles_tool, expected.handles_tool);
                assert_eq!(actual.handles_grpc, expected.handles_grpc);
                assert_eq!(actual.handles_graphql, expected.handles_graphql);
            }
            if !prefix.is_empty() {
                assert_ne!(symbols[0].handles_graphql, symbols[1].handles_graphql);
            }
        }
    }
}
