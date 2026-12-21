//! One connection, one previous source response. Keep only fingerprints and always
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

// Hash individual source lines so a context excerpt or a read page can
// cover an entire later search hit even with different interval boundaries.
fn lines<'a>(path: &str, start: usize, text: &'a str) -> impl Iterator<Item = blake3::Hash> + 'a {
    let path = path.to_owned();
    text.lines()
        .enumerate()
        .map(move |(offset, line)| crate::code::fingerprint(&path, start + offset, line))
}

impl PreviousSearch {
    pub(super) fn remember<'a>(&mut self, parts: impl Iterator<Item = (&'a str, usize, &'a str)>) {
        let shown = parts
            .flat_map(|(path, start, text)| lines(path, start, text))
            .take(2048)
            .collect::<HashSet<_>>();
        if !shown.is_empty() {
            self.shown = shown;
            self.query = None;
        }
    }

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
        let deferred = if full {
            Vec::new()
        } else {
            results.defer_secondary_matches(query)
        };
        results.complete_functions()?;
        let mut page = serde_json::to_value(&results)?;
        if !deferred.is_empty() {
            page["secondary_matches"] = json!(deferred);
        }
        let current = blake3::hash(query.trim().as_bytes());
        let mut shown = HashSet::new();
        for (i, hit) in results.hits.iter().enumerate() {
            // Java method ranges can begin on an annotation. Only claim a
            // declaration line when its name is visible at the method entry.
            if hit.location.kind == "function" && hit.location.path.ends_with(".java") {
                let name = hit.location.name.rsplit("::").next().unwrap_or_default();
                let entry =
                    hit.opening_lines
                        .iter()
                        .map(String::as_str)
                        .chain(hit.snippet.lines().take(
                            if hit.snippet_start == hit.location.start {
                                12
                            } else {
                                0
                            },
                        ));
                for (offset, line) in entry.enumerate() {
                    let line = line.trim_start();
                    if line.starts_with('@') || line.is_empty() {
                        continue;
                    }
                    if line
                        .split_once('(')
                        .is_some_and(|(prefix, _)| prefix.split_whitespace().last() == Some(name))
                    {
                        page["hits"][i]["declaration_line"] = json!(hit.location.start + offset);
                    }
                    break;
                }
            }
            if hit.snippet.len() >= 128 {
                let keys = || lines(&hit.location.path, hit.snippet_start, &hit.snippet);
                // Always include the top hit. A retry or full=true restores source.
                if !full
                    && i > 0
                    && self.query != Some(current)
                    && keys().all(|k| self.shown.contains(&k))
                {
                    let item = &mut page["hits"][i];
                    item["snippet"] = json!("");
                    item["snippet_repeated"] = json!(true);
                    continue;
                }
                shown.extend(keys().take(2048usize.saturating_sub(shown.len())));
            }
            let omitted_ranges = hit.omitted_ranges();
            if !omitted_ranges.is_empty() {
                page["hits"][i]["omitted_ranges"] = json!(omitted_ranges);
            }
            // Cite individual statements in a covered short function without
            // altering snippet text or making the client count from an annotation.
            if i < 3
                && hit.location.kind == "function"
                && hit.snippet_start == hit.location.start
                && hit.snippet_end == hit.location.end
                && hit.snippet_start > 0
                && hit.snippet_end >= hit.snippet_start
                && hit.snippet_end - hit.snippet_start < 12
                && hit.snippet.lines().count() == hit.snippet_end - hit.snippet_start + 1
            {
                page["hits"][i]["line_prefixes"] = json!(
                    hit.snippet
                        .lines()
                        .enumerate()
                        .filter_map(|(offset, line)| {
                            let line = line.trim();
                            (!matches!(line, "" | "{" | "}" | "};")).then(|| {
                                (
                                    hit.snippet_start + offset,
                                    line.chars().take(28).collect::<String>(),
                                )
                            })
                        })
                        .collect::<std::collections::BTreeMap<_, _>>()
                );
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
