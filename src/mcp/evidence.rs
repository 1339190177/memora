//! One connection, one previous search. Keep only fingerprints and always
//! perform the live search before deciding whether a snippet was repeated.
use crate::code::CodeResults;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct PreviousSearch {
    query: Option<blake3::Hash>,
    shown: HashSet<blake3::Hash>,
}

impl PreviousSearch {
    pub(super) fn project(
        &mut self,
        mut results: CodeResults,
        query: &str,
        full: bool,
    ) -> Result<Value> {
        let omitted = if full {
            0
        } else {
            results.prefer_source(query)
        };
        let generated = results.hits.split_off(results.hits.len() - omitted);
        let mut page = serde_json::to_value(&results)?;
        let current = blake3::hash(query.trim().as_bytes());
        let mut shown = HashSet::new();
        for (i, hit) in results.hits.iter().enumerate() {
            if hit.snippet.len() < 128 {
                continue;
            }
            let key = blake3::hash(&serde_json::to_vec(&(
                &hit.location.path,
                &hit.location.name,
                hit.snippet_start,
                hit.snippet_end,
                &hit.snippet,
                &hit.opening_lines,
            ))?);
            // Always include the top hit. A retry or full=true restores source.
            if !full && i > 0 && self.query != Some(current) && self.shown.contains(&key) {
                let item = &mut page["hits"][i];
                item["snippet"] = json!("");
                item["snippet_repeated"] = json!(true);
            } else {
                shown.insert(key);
            }
        }
        if omitted > 0 {
            page["generated_matches"] = json!(
                generated
                    .iter()
                    .map(|hit| &hit.location)
                    .collect::<Vec<_>>()
            );
        }
        self.shown = shown;
        self.query = Some(current);
        Ok(page)
    }
}
