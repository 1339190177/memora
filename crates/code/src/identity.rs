//! Stable cross-version symbol identity. Line numbers never participate, so
//! ordinary edits and line shifts keep the same ID. Path, kind and qualified
//! name do participate; rename and move reconciliation happens in the differ.
//! Duplicate `(kind, qualified)` symbols in one file keep distinct IDs by
//! appending `#2`, `#3`, ... in source order.
use crate::parse::Symbol;
use std::collections::HashMap;

pub const STABLE_ID_VERSION: &str = "compound-v1";

pub fn stable_id(path: &str, kind: &str, qualified: &str) -> String {
    format!("{STABLE_ID_VERSION}:{path}:{kind}:{qualified}")
}

pub fn symbol_id(path: &str, symbol: &Symbol) -> String {
    stable_id(path, &symbol.kind, &symbol.qualified)
}

pub fn assign_ids(path: &str, symbols: &[Symbol]) -> Vec<String> {
    let mut seen = HashMap::<String, usize>::new();
    symbols
        .iter()
        .map(|symbol| {
            let base = symbol_id(path, symbol);
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 { base } else { format!("{base}#{n}") }
        })
        .collect()
}

pub fn language(path: &str) -> &'static str {
    let path_ref = std::path::Path::new(path);
    let name = path_ref.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if name == "Dockerfile" || name.to_ascii_lowercase().ends_with(".dockerfile") {
        return "dockerfile";
    }
    match crate::lang::Family::shell(path_ref) {
        Some(crate::lang::Family::Bash) => return "bash",
        Some(crate::lang::Family::Zsh) => return "zsh",
        _ => {}
    }
    let lower_name = name.to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "kustomization.yaml" | "kustomization.yml"
    ) {
        return "kustomize";
    }
    if lower_name == "chart.yaml" {
        return "helm";
    }
    match path_ref
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("rs") => "rust",
        Some("py") => "python",
        Some("ts" | "mts" | "cts" | "tsx") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("go") => "go",
        Some("java") => "java",
        Some("cs") => "csharp",
        Some("php") => "php",
        Some("rb") => "ruby",
        Some("lua") => "lua",
        Some("swift") => "swift",
        Some("scala" | "sc") => "scala",
        Some("dart") => "dart",
        Some("zig") => "zig",
        Some("clj" | "cljc") => "clojure",
        Some("cljs") => "clojurescript",
        Some("r") => "r",
        Some("m") => "objc",
        Some("hs") => "haskell",
        Some("cue") => "cue",
        Some("ex" | "exs") => "elixir",
        Some("erl" | "hrl") => "erlang",
        Some("ml" | "mli") => "ocaml",
        Some("pl" | "pm") => "perl",
        Some("jl") => "julia",
        Some("fs" | "fsi" | "fsx") => "fsharp",
        Some("groovy") => "groovy",
        Some("kt" | "kts") => "kotlin",
        Some("c" | "h") => "c",
        Some("cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp") => "cpp",
        Some("sql" | "ddl" | "dml") => "sql",
        Some("cob" | "cbl" | "cpy" | "cobol") => "cobol",
        Some("graphql" | "gql") => "graphql",
        Some("proto") => "protobuf",
        Some("tf" | "tfvars") => "terraform",
        Some("hcl") => "hcl",
        Some("yaml" | "yml") if lower_name.contains("compose") => "docker-compose",
        Some("yaml" | "yml") => "yaml",
        _ => "unknown",
    }
}
