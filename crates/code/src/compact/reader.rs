use super::{FORMAT_VERSION, RECORD_LIMIT, SCHEMA_VERSION, SUMMARY_LIMIT};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json, value::RawValue};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read},
    sync::Arc,
};

/// Exact symbol ID, name or qualified name and optional outgoing edge filters.
#[derive(Clone, Copy, Debug, Default)]
pub struct CompactSnapshotQuery<'a> {
    pub symbol: Option<&'a str>,
    pub from: Option<&'a str>,
    pub relation: Option<&'a str>,
}

#[derive(Debug, Default)]
pub struct CompactSnapshotMatches {
    pub records: Vec<Value>,
    /// Declared version when a newer minor was read using the known projection.
    pub newer_schema: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    schema_version: String,
    provider: Option<String>,
}

#[derive(Default)]
struct Dictionary {
    values: Vec<Arc<str>>,
    seen: HashSet<Arc<str>>,
}

impl Dictionary {
    fn new() -> Self {
        let empty: Arc<str> = Arc::from("");
        Self {
            values: vec![empty.clone()],
            seen: HashSet::from([empty]),
        }
    }

    fn append(&mut self, row: Row<'_>) -> Result<()> {
        row.arity(3, 3, false)?;
        let base: usize = row.field(1)?;
        ensure!(
            base == self.values.len(),
            "unexpected dictionary base {base}"
        );
        let additions: Vec<String> = row.field(2)?;
        ensure!(!additions.is_empty(), "empty dictionary update");
        for value in additions {
            let entry: Arc<str> = value.into();
            ensure!(
                self.seen.insert(entry.clone()),
                "duplicate dictionary string"
            );
            self.values.push(entry);
        }
        Ok(())
    }

    fn lookup(&self, index: usize) -> Result<&str> {
        self.values
            .get(index)
            .map(AsRef::as_ref)
            .with_context(|| format!("dictionary index {index} is out of range"))
    }

    fn list(&self, indices: Vec<usize>) -> Result<Vec<&str>> {
        indices
            .into_iter()
            .map(|index| self.lookup(index))
            .collect()
    }
}

#[derive(Clone, Copy)]
struct Row<'a>(&'a [&'a RawValue]);

impl Row<'_> {
    fn arity(self, min: usize, max: usize, newer: bool) -> Result<()> {
        ensure!(
            self.0.len() >= min && (newer || self.0.len() <= max),
            "wrong record arity {}",
            self.0.len()
        );
        Ok(())
    }

    fn field<T: DeserializeOwned>(self, index: usize) -> Result<T> {
        let value = self.0.get(index).context("missing record field")?;
        serde_json::from_str(value.get()).with_context(|| format!("invalid field {index}"))
    }

    fn strings<const N: usize>(
        self,
        dictionary: &Dictionary,
        positions: [usize; N],
    ) -> Result<[&str; N]> {
        let mut values = [""; N];
        for (value, position) in values.iter_mut().zip(positions) {
            *value = dictionary.lookup(self.field(position)?)?;
        }
        Ok(values)
    }
}

fn schema_number(input: &str) -> Result<&str> {
    let digits = input.strip_prefix('+').unwrap_or(input);
    ensure!(
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()),
        "schema version must have decimal major and minor numbers"
    );
    Ok(digits.trim_start_matches('0'))
}

fn newer_minor(version: &str) -> Result<bool> {
    let (major, minor) = version
        .split_once('.')
        .context("schema version must be major.minor")?;
    let (supported_major, supported_minor) =
        SCHEMA_VERSION.split_once('.').expect("schema version");
    ensure!(
        schema_number(major)? == supported_major,
        "unsupported compact snapshot schema major {major:?}"
    );
    let minor = schema_number(minor)?;
    Ok((minor.len(), minor) > (supported_minor.len(), supported_minor))
}

fn summary_prefix(line: &[u8]) -> bool {
    let line = &line[..line.len().min(4096)];
    line.trim_ascii_start()
        .strip_prefix(b"[")
        .and_then(|rest| rest.trim_ascii_start().strip_prefix(b"\"m\""))
        .is_some_and(|rest| rest.trim_ascii_start().starts_with(b","))
}

fn read_row(reader: &mut impl BufRead, bytes: &mut Vec<u8>, allow_summary: bool) -> Result<bool> {
    bytes.clear();
    (&mut *reader)
        .take(RECORD_LIMIT as u64)
        .read_until(b'\n', bytes)?;
    if bytes.len() == RECORD_LIMIT && !bytes.ends_with(b"\n") {
        ensure!(
            allow_summary && summary_prefix(bytes),
            "compact snapshot row exceeds the size limit"
        );
        reader
            .take((SUMMARY_LIMIT - RECORD_LIMIT) as u64)
            .read_until(b'\n', bytes)?;
        ensure!(
            bytes.len() < SUMMARY_LIMIT || bytes.ends_with(b"\n"),
            "compact snapshot summary exceeds the size limit"
        );
    }
    Ok(!bytes.is_empty())
}

/// Validate a complete compact v1 artifact and collect its matching NDJSON
/// records. The scan retains the dictionary and matches for one query.
pub fn query_compact_snapshot(
    input: impl Read,
    query: CompactSnapshotQuery<'_>,
) -> Result<CompactSnapshotMatches> {
    let symbol = query.symbol.filter(|value| !value.is_empty());
    let from = query.from.filter(|value| !value.is_empty());
    let relation = query
        .relation
        .filter(|value| !value.is_empty())
        .map(str::to_uppercase);
    ensure!(
        symbol.is_some() || from.is_some(),
        "snapshot query requires a symbol or source ID"
    );
    ensure!(
        relation.is_none() || from.is_some(),
        "relation filter requires a source ID"
    );

    let mut reader = BufReader::new(input);
    let mut bytes = Vec::new();
    let mut dictionary = Dictionary::new();
    let mut matches = CompactSnapshotMatches::default();
    let mut line = 0;
    let mut summary = false;
    let mut memora = false;

    while !summary && read_row(&mut reader, &mut bytes, line > 0)? {
        line += 1;
        let mut input = bytes.as_slice();
        if line == 1 {
            for (bom, encoding) in [
                (&b"\xff\xfe\0\0"[..], "UTF-32LE"),
                (&b"\0\0\xfe\xff"[..], "UTF-32BE"),
                (&b"\xff\xfe"[..], "UTF-16LE"),
                (&b"\xfe\xff"[..], "UTF-16BE"),
            ] {
                ensure!(
                    !input.starts_with(bom),
                    "compact snapshot uses {encoding}. Save the artifact as UTF-8."
                );
            }
            input = input.strip_prefix(b"\xef\xbb\xbf").unwrap_or(input);
        }
        let context = || format!("compact snapshot line {line}");
        let fields: Vec<&RawValue> = serde_json::from_slice(input).with_context(context)?;
        let row = Row(&fields);
        let tag: String = row.field(0).with_context(context)?;
        if line == 1 {
            ensure!(tag == "h", "compact snapshot header must be first");
            row.arity(3, 3, false).with_context(context)?;
            let version: u64 = row.field(1).with_context(context)?;
            ensure!(
                version == FORMAT_VERSION,
                "unsupported compact snapshot format version {version}"
            );
            let header: Header = row.field(2).with_context(context)?;
            memora = header.provider.as_deref() == Some("memora");
            if newer_minor(&header.schema_version).with_context(context)? {
                matches.newer_schema = Some(header.schema_version);
            }
            continue;
        }
        let newer = matches.newer_schema.is_some();
        let decoded = match tag.as_str() {
            "h" => bail!("duplicate compact snapshot header at line {line}"),
            "d" => dictionary.append(row).map(|()| None),
            "m" => {
                row.arity(2, 2, false).with_context(context)?;
                ensure!(
                    fields[1].get().starts_with('{'),
                    "compact snapshot summary must be an object"
                );
                summary = true;
                Ok(None)
            }
            "f" | "x" => validate_node(&tag, row, &dictionary, newer).map(|()| None),
            "s" => decode_symbol(row, &dictionary, newer, symbol),
            "r" => decode_relation(row, &dictionary, newer, from, relation.as_deref(), memora),
            _ if newer && !tag.is_empty() => Ok(None),
            _ => bail!("unknown compact snapshot tag {tag:?} at line {line}"),
        };
        if let Some(record) = decoded.with_context(context)? {
            matches.records.push(record);
        }
    }
    ensure!(line > 0, "compact snapshot is missing its header");
    ensure!(summary, "compact snapshot is missing its summary");
    loop {
        let tail = reader.fill_buf()?;
        if tail.is_empty() {
            break;
        }
        ensure!(
            tail.iter().all(u8::is_ascii_whitespace),
            "compact snapshot has data after its summary"
        );
        let length = tail.len();
        reader.consume(length);
    }
    matches.records.sort_by(|left, right| {
        let key = |record: &Value| {
            if record["record_type"] == "symbol" {
                0
            } else {
                1
            }
        };
        let string_at = |record, field| super::string(record, field);
        (
            key(left),
            string_at(left, "id"),
            string_at(left, "type"),
            string_at(left, "from_id"),
            string_at(left, "to_id"),
        )
            .cmp(&(
                key(right),
                string_at(right, "id"),
                string_at(right, "type"),
                string_at(right, "from_id"),
                string_at(right, "to_id"),
            ))
    });
    Ok(matches)
}

fn validate_node(tag: &str, row: Row<'_>, dictionary: &Dictionary, newer: bool) -> Result<()> {
    if tag == "f" {
        row.arity(6, 6, newer)?;
        row.strings(dictionary, [1, 2, 3, 4])?;
        row.field::<u64>(5)?;
    } else {
        row.arity(12, 12, newer)?;
        row.strings(dictionary, [1, 2, 3, 4, 7, 8, 10, 11])?;
        row.field::<u64>(5)?;
        row.field::<u64>(6)?;
        row.field::<bool>(9)?;
    }
    Ok(())
}

fn put_string(record: &mut Map<String, Value>, field: &str, value: &str) {
    if !value.is_empty() {
        record.insert(field.into(), json!(value));
    }
}

fn decode_symbol(
    row: Row<'_>,
    dictionary: &Dictionary,
    newer: bool,
    query: Option<&str>,
) -> Result<Option<Value>> {
    row.arity(14, 14, newer)?;
    let [
        id,
        stable_id_version,
        kind,
        name,
        qualified_name,
        file_path,
        signature,
        body_hash,
        language,
        container_id,
    ] = row.strings(dictionary, [1, 2, 3, 4, 5, 6, 9, 10, 11, 12])?;
    let start_line: u64 = row.field(7)?;
    let end_line: u64 = row.field(8)?;
    let aliases = dictionary.list(row.field::<Option<Vec<usize>>>(13)?.unwrap_or_default())?;
    if !query.is_some_and(|query| [id, name, qualified_name].contains(&query)) {
        return Ok(None);
    }
    let mut result = json!({
        "record_type": "symbol",
        "id": id, "stable_id_version": stable_id_version, "kind": kind, "name": name,
        "qualified_name": qualified_name, "file_path": file_path, "start_line": start_line,
        "end_line": end_line, "signature": signature, "body_hash": body_hash, "language": language,
    });
    let record = result.as_object_mut().expect("symbol object");
    put_string(record, "container_id", container_id);
    if !aliases.is_empty() {
        record.insert("aliases".into(), json!(aliases));
    }
    Ok(Some(result))
}

fn decode_relation(
    row: Row<'_>,
    dictionary: &Dictionary,
    newer: bool,
    from: Option<&str>,
    relation: Option<&str>,
    memora: bool,
) -> Result<Option<Value>> {
    row.arity(11, 12, newer)?;
    let [from_id, to_id, kind, reason, scope, resolution, target_kind] =
        row.strings(dictionary, [1, 2, 3, 5, 6, 7, 8])?;
    let confidence: f64 = row.field(4)?;
    let retained = from == Some(from_id) && relation.is_none_or(|relation| relation == kind);
    let raw_evidence: Option<Vec<Vec<&RawValue>>> = serde_json::from_str(row.0[9].get())?;
    let mut evidence = Vec::new();
    for entry in raw_evidence.into_iter().flatten() {
        let entry = Row(&entry);
        entry.arity(5, 5, newer)?;
        let [kind, path, detail] = entry.strings(dictionary, [0, 1, 4])?;
        let start: u64 = entry.field(2)?;
        let end: u64 = entry.field(3)?;
        if retained {
            let mut item = Map::from_iter([("kind".into(), json!(kind))]);
            put_string(&mut item, "file_path", path);
            put_string(&mut item, "detail", detail);
            if start > 0 {
                item.insert("start_line".into(), json!(start));
            }
            if end > 0 {
                item.insert("end_line".into(), json!(end));
            }
            evidence.push(item);
        }
    }
    let warning_codes = row
        .field::<Option<Vec<usize>>>(10)?
        .map(|indices| dictionary.list(indices))
        .transpose()?;
    let evidence_dropped: u64 = if row.0.len() >= 12 { row.field(11)? } else { 0 };
    if !retained {
        return Ok(None);
    }
    let mut result = json!({
        "record_type": "relation", "from_id": from_id, "to_id": to_id, "type": kind,
        "confidence": confidence, "reason": reason, "warning_codes": warning_codes,
        "provenance": wire_provenance(kind, resolution, reason, memora),
    });
    let record = result.as_object_mut().expect("relation object");
    for (field, value) in [
        ("relation_scope", scope),
        ("resolution", resolution),
        ("target_kind", target_kind),
    ] {
        put_string(record, field, value);
    }
    if !evidence.is_empty() {
        record.insert("evidence".into(), json!(evidence));
    }
    if evidence_dropped > 0 {
        record.insert("evidence_dropped".into(), json!(evidence_dropped));
    }
    Ok(Some(result))
}

// Compact v1 carries the inputs from which Entire Graph derives provenance.
fn wire_provenance(kind: &str, resolution: &str, reason: &str, memora: bool) -> &'static str {
    // Memora stores the original classification in the compact reason field.
    if memora {
        match reason {
            "extracted" => return "EXTRACTED",
            "inferred" => return "INFERRED",
            "ambiguous" => return "AMBIGUOUS",
            _ => {}
        }
    }
    if matches!(
        kind,
        "HANDLES_ROUTE"
            | "HANDLES_GRPC"
            | "HANDLES_GRAPHQL"
            | "HANDLES_TRPC"
            | "HTTP_CALLS"
            | "EMITS"
            | "LISTENS_ON"
            | "HANDLES_TOOL"
            | "SIMILAR_TO"
            | "TESTS"
    ) {
        return "INFERRED";
    }
    match resolution {
        "exact" | "full" | "resolved" | "import_resolved" | "package" => "EXTRACTED",
        "type_inferred" => "INFERRED",
        _ => "AMBIGUOUS",
    }
}
