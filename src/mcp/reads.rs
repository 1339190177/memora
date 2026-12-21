//! Link reads only when their schemas or returned values establish a match.
use rmcp::model::Tool;
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn is_read(tool: &Tool) -> bool {
    tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true)
}

pub(super) struct ReadPath {
    pub provider: String,
    pub input: String,
}

impl ReadPath {
    pub fn available(&self, query: &str) -> bool {
        query.split_whitespace().any(|token| {
            token
                .split_once('=')
                .is_some_and(|(key, value)| key == self.input && !value.is_empty())
        })
    }
}

fn input(tool: &Tool) -> Option<(&str, &str)> {
    let [key] = tool.input_schema.get("required")?.as_array()?.as_slice() else {
        return None;
    };
    let key = key.as_str()?;
    let ty = tool
        .input_schema
        .get("properties")?
        .get(key)?
        .get("type")?
        .as_str()?;
    matches!(ty, "integer" | "string").then_some((key, ty))
}

fn compatible(source: &Tool, target: &Tool) -> bool {
    source.name != target.name
        && is_read(source)
        && is_read(target)
        && source.name.rsplit_once('.').is_some_and(|(scope, _)| {
            target
                .name
                .rsplit_once('.')
                .is_some_and(|(other, _)| scope == other)
        })
}

// Require one unambiguous, independently callable provider. Text-only tools
// have no declared result fields and cannot create a link before execution.
pub(super) fn paths(tools: &[Tool]) -> HashMap<String, ReadPath> {
    let mut paths = HashMap::new();
    for target in tools {
        let Some((key, ty)) = input(target) else {
            continue;
        };
        let mut sources = tools.iter().filter(|source| {
            compatible(source, target)
                && source
                    .input_schema
                    .get("required")
                    .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
                && source
                    .output_schema
                    .as_ref()
                    .and_then(|out| out.get("properties"))
                    .and_then(|props| props.get(key))
                    .is_some_and(|field| field["type"] == ty)
        });
        if let Some(source) = sources.next()
            && sources.next().is_none()
        {
            paths.insert(
                target.name.to_string(),
                ReadPath {
                    provider: source.name.to_string(),
                    input: key.to_owned(),
                },
            );
        }
    }
    paths
}

// Only inspect result fields for a same-namespace read with one required input.
// Never forward the value, or interpret result text as a tool name.
pub(super) fn follows(source: &Tool, target: &Tool, result: &Value) -> bool {
    if !compatible(source, target) {
        return false;
    }
    let Some((key, ty)) = input(target) else {
        return false;
    };
    let usable = |row: &Value| match ty {
        "integer" => row[key].is_i64(),
        "string" => row[key].as_str().is_some_and(|s| !s.is_empty()),
        _ => false,
    };
    usable(result)
        || result
            .as_array()
            .is_some_and(|rows| rows.iter().any(usable))
}
