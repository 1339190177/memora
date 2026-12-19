//! Stable cross-version symbol identity. Line numbers never participate, so
//! ordinary edits and line shifts keep the same ID. Path, kind and qualified
//! name do participate; rename and move reconciliation happens in the differ.
use crate::parse::Symbol;

pub const STABLE_ID_VERSION: &str = "compound-v1";

pub fn stable_id(path: &str, kind: &str, qualified: &str) -> String {
    format!("{STABLE_ID_VERSION}:{path}:{kind}:{qualified}")
}

pub fn symbol_id(path: &str, symbol: &Symbol) -> String {
    stable_id(path, &symbol.kind, &symbol.qualified)
}

pub fn language(path: &str) -> &'static str {
    match std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
    {
        Some("rs") => "rust",
        Some("py") => "python",
        Some("ts" | "mts" | "cts" | "tsx") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        _ => "unknown",
    }
}
