//! Entire Graph compact snapshot v1. This projection keeps Memora IDs and
//! adapts the graph to the public positional rows understood by its loader.
use anyhow::{Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Write,
    path::Path,
};

mod reader;
pub use reader::{CompactSnapshotMatches, CompactSnapshotQuery, query_compact_snapshot};

const FORMAT_VERSION: u64 = 1;
const SCHEMA_VERSION: &str = "1.6";
const RECORD_LIMIT: usize = 16 * 1024 * 1024;
const SUMMARY_LIMIT: usize = 128 * 1024 * 1024;

struct Encoder<'a, W> {
    output: W,
    dictionary: HashMap<&'a str, usize>,
    additions: Vec<&'a str>,
    line: Vec<u8>,
}

impl<'a, W: Write> Encoder<'a, W> {
    fn intern(&mut self, value: &'a str) -> usize {
        let next = self.dictionary.len();
        *self.dictionary.entry(value).or_insert_with(|| {
            self.additions.push(value);
            next
        })
    }

    fn row(&mut self, data: impl Serialize) -> Result<()> {
        if !self.additions.is_empty() {
            let additions = std::mem::take(&mut self.additions);
            let base = self.dictionary.len() - additions.len();
            self.write(("d", base, &additions), RECORD_LIMIT)?;
            self.additions = additions;
            self.additions.clear();
        }
        self.write(data, RECORD_LIMIT)
    }

    fn write(&mut self, row: impl Serialize, max_bytes: usize) -> Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, &row)?;
        ensure!(
            self.line.len() < max_bytes,
            "compact snapshot row exceeds the reader's {max_bytes}-byte limit"
        );
        self.line.push(b'\n');
        self.output.write_all(&self.line)?;
        Ok(())
    }

    fn external(&mut self, id: &'a str, kind: &'a str, value: &'a str) -> Result<()> {
        let id = self.intern(id);
        let kind = self.intern(kind);
        let value = self.intern(value);
        self.row(("x", id, kind, value, 0, 0, 0, 0, 0, true, 0, 0))
    }
}

fn string<'a>(record: &'a Value, key: &str) -> &'a str {
    record[key].as_str().unwrap_or_default()
}

fn count(record: &Value, key: &str) -> u64 {
    record[key].as_u64().unwrap_or_default()
}

pub(crate) fn write(records: &[Value], output: impl Write) -> Result<()> {
    let [header, body @ .., summary] = records else {
        bail!("compact snapshot requires a header and summary");
    };
    let mut nodes = HashMap::new();
    let mut containers = HashMap::new();
    let mut unresolved = BTreeSet::new();
    let mut languages: BTreeMap<&str, LanguageCounts> = BTreeMap::new();
    for record in body {
        let kind = string(record, "record_type");
        let language = string(record, "language");
        match kind {
            "file" | "symbol" | "external" => {
                nodes.insert(string(record, "id"), (kind, string(record, "path")));
                if !language.is_empty() {
                    let totals = languages.entry(language).or_default();
                    totals.files += u64::from(kind == "file");
                    totals.symbols += u64::from(kind == "symbol");
                }
            }
            "relation" => {
                let to = string(record, "to_id");
                if record["type"] == "CONTAINS" {
                    containers.insert(to, string(record, "from_id"));
                }
                if to.starts_with("unresolved:") {
                    unresolved.insert(to);
                }
            }
            "unresolved_call" => {}
            kind => bail!("unsupported snapshot record {kind:?}"),
        }
    }

    let root = string(header, "project");
    let repo_name = Path::new(root).file_name().and_then(|name| name.to_str());
    let full = header["profile"] == "full";
    let mut schema_features = vec![
        "completeness_breakdown",
        "completeness_health",
        "partial_failure_effect_scope",
    ];
    if full {
        schema_features.push("relation_evidence");
    }
    let file_header = json!({
        "schema_version": SCHEMA_VERSION,
        "provider": "memora",
        "provider_version": env!("CARGO_PKG_VERSION"),
        "repo_root": root,
        "repo_key": format!("local/{}", repo_name.unwrap_or("project")),
        "commit": string(header, "revision"),
        "tree": string(header, "tree"),
        "capabilities": ["snapshot"],
        "schema_features": schema_features,
        "profile": header["profile"],
        "profile_limits": {
            "evidence": if full { "full" } else { "none" },
            "call_resolution": header["profile_limits"]["call_resolution"],
        },
        "relation_set": header["relation_set"],
        "skipped_relation_families": header["skipped_relation_families"],
    });
    let mut writer = Encoder {
        output,
        dictionary: HashMap::from([("", 0)]),
        additions: Vec::new(),
        line: Vec::new(),
    };
    writer.write(("h", FORMAT_VERSION, file_header), RECORD_LIMIT)?;
    for id in unresolved {
        writer.external(id, "unresolved", id.trim_start_matches("unresolved:"))?;
    }
    let mut written_externals = BTreeSet::new();
    for record in body {
        let id = string(record, "id");
        let tag = string(record, "record_type");
        let start = count(record, "start");
        let end = count(record, "end");
        let mut field = |name| writer.intern(string(record, name));
        match tag {
            "file" => {
                let row = (
                    "f",
                    field("id"),
                    field("path"),
                    field("digest"),
                    field("language"),
                    0,
                );
                writer.row(row)?;
            }
            "external" if written_externals.insert(id) => {
                writer.external(id, string(record, "kind"), string(record, "value"))?;
            }
            "symbol" => {
                let id_index = field("id");
                let id_version = writer.intern(string(header, "stable_id_version"));
                let mut field = |name| writer.intern(string(record, name));
                let row = (
                    "s",
                    id_index,
                    id_version,
                    field("kind"),
                    field("name"),
                    field("qualified"),
                    field("path"),
                    start,
                    end,
                    field("signature"),
                    field("body_hash"),
                    field("language"),
                    writer.intern(containers.get(id).copied().unwrap_or_default()),
                    [] as [usize; 0],
                );
                writer.row(row)?;
            }
            "relation" => {
                let from = string(record, "from_id");
                let to = string(record, "to_id");
                let (_, source_path) = nodes.get(from).copied().unwrap_or_default();
                let (target_kind, target_path) = nodes.get(to).copied().unwrap_or_else(|| {
                    if to.starts_with("unresolved:") {
                        ("external", "")
                    } else {
                        ("", "")
                    }
                });
                let scope = if target_kind == "external" {
                    "external"
                } else if !source_path.is_empty() && source_path == target_path {
                    "file"
                } else {
                    ""
                };
                let from = field("from_id");
                let to = field("to_id");
                let kind = field("type");
                let confidence = record["confidence"].as_f64().unwrap_or_default();
                let reason = field("provenance");
                let scope = writer.intern(scope);
                let resolution = writer.intern(string(record, "resolution"));
                let target_kind = writer.intern(target_kind);
                let line = count(record, "line");
                let explicit: Vec<_> = record["evidence"]
                    .as_array()
                    .filter(|_| full)
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        (
                            writer.intern(string(item, "kind")),
                            writer.intern(string(item, "file_path")),
                            count(item, "start_line"),
                            count(item, "end_line"),
                            writer.intern(string(item, "detail")),
                        )
                    })
                    .collect();
                let fallback = if explicit.is_empty() && full && !source_path.is_empty() && line > 0
                {
                    Some((
                        writer.intern("source_location"),
                        writer.intern(source_path),
                        line,
                        line,
                        0,
                    ))
                } else {
                    None
                };
                let evidence = if explicit.is_empty() {
                    fallback.as_slice()
                } else {
                    &explicit
                };
                writer.row((
                    "r",
                    from,
                    to,
                    kind,
                    confidence,
                    reason,
                    scope,
                    resolution,
                    target_kind,
                    evidence,
                    [] as [usize; 0],
                ))?;
            }
            "external" | "unresolved_call" => {}
            _ => unreachable!("record type checked when collecting nodes"),
        }
    }
    writer.write(("m", project_summary(summary, &languages)), SUMMARY_LIMIT)
}

#[derive(Default, Serialize)]
struct LanguageCounts {
    files: u64,
    symbols: u64,
}

fn project_summary(summary: &Value, languages: &BTreeMap<&str, LanguageCounts>) -> Value {
    let warnings = summary["warnings"].as_array().into_iter().flatten();
    let mut partial_failures = Vec::new();
    let mut diagnostics = Vec::new();
    for warning in warnings {
        let path = string(warning, "path");
        let code = string(warning, "code");
        let file_failure = matches!(code, "W_SOURCE_UNREADABLE" | "W_PARSE_FAILED");
        let item = json!({
            "code": code,
            "severity": "warning",
            "file_path": path,
            "detail": string(warning, "message"),
            "effect_scope": string(warning, "effect_scope"),
            "effect_on_semantic_completeness": if file_failure { "partial" } else { "none" },
        });
        if file_failure {
            partial_failures.push(item.clone());
        }
        diagnostics.push(item);
    }
    let completeness = &summary["completeness"];
    let relations = summary["relations"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, count)| count.as_u64())
        .sum::<u64>();
    json!({
        "record_type": "summary",
        "languages": languages.keys().collect::<Vec<_>>(),
        "stats": {
            "files": summary["files"],
            "parsed_files": completeness["indexed_files"],
            "symbols": summary["symbols"],
            "relations": relations,
            "partial_failures": summary["partial_failures"],
            "completeness_level": completeness["status"],
        },
        "warnings": diagnostics,
        "partial_failures": partial_failures,
        "completeness": {
            "languages": languages,
            "relations": summary["relations"],
            "health": {
                "status": completeness["status"],
                "source_files": completeness["source_files"],
                "flagged_files": completeness["flagged_files"],
                "flagged_percentage": completeness["flagged_percentage"],
                "threshold_percentage": completeness["threshold_percentage"].as_f64().unwrap_or_default() as u64,
            },
        },
    })
}
