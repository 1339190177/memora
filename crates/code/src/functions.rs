//! One immutable set of postings per shared function definition. Read the
//! signature and body from redacted chunks, and outgoing calls from the AST.
use crate::{parse::Symbol, search::terms};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

pub(super) fn insert(db: &Connection, id: i64, sym: &Symbol) -> Result<()> {
    let Some(first) = sym.chunks.first().filter(|_| sym.kind == "function") else {
        return Ok(());
    };
    let source = sym
        .chunks
        .iter()
        .flat_map(|c| c.body.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    // A redacted or language-specific synthetic declaration may not be a
    // prefix. Never fall back to indexing the unredacted signature.
    let (signature, body) = match source.strip_prefix(&sym.signature) {
        Some(rest) => (&source[..sym.signature.len()], rest.trim_start()),
        None => ("", source.as_str()),
    };
    let (doc, implementation) = body
        .split_at_checked(sym.docstring_bytes)
        .filter(|_| !signature.is_empty())
        .unwrap_or(("", body));
    let hidden = sym
        .chunks
        .iter()
        .filter(|chunk| chunk.body.contains("[redacted]"))
        .flat_map(|chunk| {
            chunk
                .body
                .lines()
                .enumerate()
                .filter(|(_, line)| *line == "[redacted]")
                .map(|(offset, _)| chunk.first + offset)
        })
        .collect::<BTreeSet<_>>();
    let calls = sym
        .calls
        .iter()
        .filter(|site| {
            !hidden.contains(&site.line)
                && !memora_storage::sensitive(&site.name)
                && !memora_storage::sensitive(&site.receiver)
        })
        .map(|site| format!("{} {}", site.receiver, site.name))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" ");
    db.prepare_cached(
        "INSERT INTO code_functions(rowid,signature,implementation,calls,documentation) VALUES(?,?,?,?,?)"
    )?.execute(params![id, terms(&format!("{} {signature}", sym.qualified)),
        terms(implementation), terms(&calls), terms(&format!("{} {doc}", first.prefix))])?;
    Ok(())
}
