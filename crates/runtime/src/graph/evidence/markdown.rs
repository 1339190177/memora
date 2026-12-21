//! CommonMark parsing is deliberately independent of symbol resolution.
use super::{Entity, Evidence, Graph};
use anyhow::{Context, Result};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const PARSER_VERSION: i64 = 4;
pub(super) const MAX_PROSE_BYTES: usize = 6000;

// CommonMark folds newlines inside an inline code span into spaces. For
// source locations and evidence validation, keep the physical lines.
fn inline_code<'a>(raw: &'a str, normalized: &'a str) -> &'a str {
    if raw.contains('\n') {
        raw.trim_matches('`')
    } else {
        normalized
    }
}

pub(super) fn is_markdown(path: &str) -> bool {
    memora_code::is_markdown(Path::new(path))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum Form {
    Code,
    Link,
    Wiki,
    Term,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Mention {
    pub form: Form,
    pub value: String,
    pub line: usize,
    pub owner: usize,
}

#[derive(Default, Debug, Deserialize, Serialize)]
pub(super) struct Section {
    pub label: String,
    pub anchor: String,
    pub kind: String,
    pub line: usize,
    pub end: usize,
    pub parent: usize,
    text: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Document {
    pub sections: Vec<Section>,
    pub mentions: Vec<Mention>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Declaration {
    /// Two consecutive mentions on one line, at left and left + 1.
    pub left: usize,
    pub relation: String,
}

// Only the entire literal statement qualifies. A negation, condition,
// question, example fence or additional clause cannot match this grammar.
fn declaration(line: &str, left: &Mention, right: &Mention) -> Option<&'static str> {
    let token = |m: &Mention| match m.form {
        Form::Code => Some(format!("`{}`", m.value)),
        Form::Wiki => Some(format!("[[{}]]", m.value)),
        _ => None,
    };
    let line = line.trim().trim_end_matches(['.', '。']);
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let connector = line
        .strip_prefix(&token(left)?)?
        .strip_suffix(&token(right)?)?
        .trim();
    match connector.to_ascii_lowercase().as_str() {
        "requires" | "需要" => Some("REQUIRES"),
        "depends on" | "依赖" | "依赖于" => Some("DEPENDS_ON"),
        "implements" | "实现" | "实现了" => Some("IMPLEMENTS"),
        "is part of" | "属于" => Some("PART_OF"),
        "is the rationale for" | "是以下决策的依据" => Some("RATIONALE_FOR"),
        "shares data with" => Some("SHARES_DATA_WITH"),
        _ => None,
    }
}

pub(super) fn slug(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some('-')
            } else if c.is_alphanumeric() || matches!(c, '-' | '_') {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

fn term_in_title(title: &str) -> Option<&str> {
    let (kind, term) = title.split_once([':', '：'])?;
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "concept" | "term" | "概念" | "术语"
    )
    .then(|| term.trim())
    .filter(|name| !name.is_empty())
}

fn item(line: &str) -> Option<(&'static str, &str)> {
    let trimmed = line.trim();
    let numbered = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
    if numbered.len() < trimmed.len()
        && let Some(text) = numbered.strip_prefix(['.', ')'])
    {
        return Some(("step", text.trim()));
    }
    let text = trimmed.strip_prefix(['-', '+', '*'])?.trim();
    let lower = text.to_ascii_lowercase();
    ["must ", "never ", "do not ", "必须", "不得", "禁止", "不能"]
        .iter()
        .any(|s| lower.contains(s))
        .then_some(("rule", text))
}

fn heading_kind(title: &str) -> &'static str {
    let lower = title.to_ascii_lowercase();
    if lower.contains("workflow") || title.contains("流程") {
        "workflow"
    } else if lower.starts_with("adr") || lower.starts_with("decision") || title.starts_with("决策")
    {
        "decision"
    } else {
        "section"
    }
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_WIKILINKS
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_DEFINITION_LIST
}

impl Document {
    pub fn key(&self, path: &str, index: usize) -> String {
        let section = &self.sections[index];
        match section.kind.as_str() {
            "document" => format!("doc:{path}"),
            "step" | "rule" => format!("{}:{path}:{}", section.kind, section.line),
            _ => format!("section:{path}#{}", section.anchor),
        }
    }

    pub fn owner(&self, line: usize) -> usize {
        let mut index = self
            .sections
            .partition_point(|s| s.line <= line)
            .saturating_sub(1);
        while index > 0 && self.sections[index].end < line {
            index = self.sections[index].parent;
        }
        index
    }

    fn mention(&mut self, form: Form, value: &str, line: usize, owner: usize) {
        let value = value.trim();
        if !value.is_empty()
            && value.len() <= 1024
            && !value.chars().any(char::is_control)
            && !memora_storage::sensitive(value)
        {
            self.mentions.push(Mention {
                form,
                value: value.into(),
                line,
                owner,
            });
        }
    }

    fn parse(src: &str, path: &str) -> Document {
        let lines = src.match_indices('\n').map(|(i, _)| i).collect::<Vec<_>>();
        let line_at = |pos| lines.partition_point(|&n| n < pos) + 1;
        let end = src.lines().count().max(1);
        let mut doc = Document {
            sections: vec![Section {
                label: path.into(),
                kind: "document".into(),
                line: 1,
                end,
                ..Section::default()
            }],
            mentions: vec![],
            declarations: vec![],
        };
        let mut headings = vec![(0, 0)];
        let mut items = Vec::new();
        let mut current = 0;
        let mut in_heading = false;
        let mut in_link = false;
        let mut skip = 0usize;
        let mut used = HashSet::new();
        let mut next = HashMap::new();
        for (event, range) in Parser::new_ext(src, options()).into_offset_iter() {
            let line = line_at(range.start);
            match event {
                Event::Start(
                    Tag::CodeBlock(_) | Tag::MetadataBlock(_) | Tag::Image { .. } | Tag::HtmlBlock,
                ) => skip += 1,
                Event::End(
                    TagEnd::CodeBlock
                    | TagEnd::MetadataBlock(_)
                    | TagEnd::Image
                    | TagEnd::HtmlBlock,
                ) => skip = skip.saturating_sub(1),
                _ if skip > 0 => {}
                Event::Start(Tag::Heading { level, id, .. }) => {
                    while headings
                        .last()
                        .is_some_and(|&(depth, _)| depth >= level as usize)
                    {
                        let (_, i) = headings.pop().unwrap();
                        doc.sections[i].end = line.saturating_sub(1).max(doc.sections[i].line);
                    }
                    current = doc.sections.len();
                    doc.sections.push(Section {
                        parent: headings.last().unwrap().1,
                        line,
                        end,
                        anchor: id.as_deref().unwrap_or_default().into(),
                        ..Section::default()
                    });
                    headings.push((level as usize, current));
                    in_heading = true;
                }
                Event::End(TagEnd::Heading(_)) => {
                    in_heading = false;
                    let section = &mut doc.sections[current];
                    let title = section
                        .label
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    section.label = title.chars().take(240).collect();
                    section.kind = heading_kind(&title).into();
                    let mut base = std::mem::take(&mut section.anchor);
                    if base.is_empty() {
                        base = slug(&section.label);
                    }
                    if base.is_empty() {
                        base = format!("section-{line}");
                    }
                    let counter = next.entry(base.clone()).or_insert(0);
                    let mut anchor = base.clone();
                    while !used.insert(anchor.clone()) {
                        *counter += 1;
                        anchor = format!("{base}-{counter}");
                    }
                    section.anchor = anchor;
                    if let Some(name) = term_in_title(&title) {
                        doc.mention(Form::Term, name, line, current);
                    }
                }
                Event::Start(Tag::Item) => {
                    items.push(current);
                    if let Some((kind, label)) =
                        item(src[range.clone()].lines().next().unwrap_or_default())
                        && !label.is_empty()
                    {
                        let parent = current;
                        current = doc.sections.len();
                        doc.sections.push(Section {
                            label: label.chars().take(180).collect(),
                            kind: kind.into(),
                            parent,
                            line,
                            end: line_at(range.end.saturating_sub(1)),
                            ..Section::default()
                        });
                    }
                }
                Event::End(TagEnd::Item) => {
                    current = items.pop().unwrap_or(0);
                }
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }) => {
                    in_link = true;
                    let form = if matches!(link_type, LinkType::WikiLink { .. }) {
                        Form::Wiki
                    } else {
                        Form::Link
                    };
                    if !dest_url.contains("://")
                        && !dest_url.starts_with("mailto:")
                        && !dest_url.starts_with("data:")
                    {
                        doc.mention(form, &dest_url, line, current);
                    }
                }
                Event::End(TagEnd::Link) => in_link = false,
                Event::Start(Tag::Strong) if !in_link && !in_heading => {
                    let value = src[range.clone()].trim_matches(['*', '_']);
                    if src[range.end..]
                        .trim_start_matches(' ')
                        .starts_with([':', '：'])
                        && !value.contains(['`', '[', '\n'])
                    {
                        doc.mention(Form::Term, value, line, current);
                    }
                }
                Event::Code(ref value) | Event::Text(ref value) => {
                    if matches!(event, Event::Code(_)) && !in_link {
                        let code = inline_code(&src[range.clone()], value);
                        let prefix = &code[..code.len() - code.trim_start().len()];
                        let site = line + prefix.matches('\n').count();
                        doc.mention(Form::Code, code, site, current);
                    }
                    let section = &mut doc.sections[current];
                    if in_heading {
                        section.label.push_str(value);
                    } else {
                        section.text.push(' ');
                        section.text.push_str(value);
                    }
                }
                _ => {}
            }
        }
        for (left, pair) in doc.mentions.windows(2).enumerate() {
            let [a, b] = pair else { continue };
            if a.line != b.line || a.owner != b.owner {
                continue;
            }
            let start = a.line.checked_sub(2).map_or(0, |i| lines[i] + 1);
            let end = lines.get(a.line - 1).copied().unwrap_or(src.len());
            if end - start <= 2048
                && let Some(relation) = declaration(&src[start..end], a, b)
            {
                doc.declarations.push(Declaration {
                    left,
                    relation: relation.into(),
                });
            }
        }
        doc
    }
}

pub(super) struct CacheChanges {
    stale: bool,
    parsed: Vec<String>,
}

const STALE: &str = "FROM graph_markdown WHERE project=?1 AND (parser<>?2 OR NOT EXISTS
    (SELECT 1 FROM code_file f WHERE f.project=?1 AND f.path=graph_markdown.path
     AND f.digest=graph_markdown.digest))";

impl Graph {
    pub(super) fn load_documents(
        &mut self,
        db: &Connection,
        project: &str,
    ) -> Result<CacheChanges> {
        let mut paths: Vec<_> = self
            .digests
            .keys()
            .filter(|p| is_markdown(p))
            .cloned()
            .collect();
        paths.sort();
        let mut changes = CacheChanges {
            stale: db.query_row(
                &format!("SELECT EXISTS(SELECT 1 {STALE})"),
                params![project, PARSER_VERSION],
                |r| r.get(0),
            )?,
            parsed: Vec::new(),
        };
        let mut read = db.prepare(
            "SELECT document FROM graph_markdown WHERE project=? AND path=? AND digest=? AND parser=?")?;
        for path in paths {
            let digest = &self.digests[&path];
            let doc: Document = if let Some(json) = read
                .query_row(params![project, path, digest, PARSER_VERSION], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
            {
                self.coverage.markdown_reused += 1;
                serde_json::from_str(&json)?
            } else {
                let src = memora_code::indexed_markdown(Path::new(project), &path, digest)?
                    .context("Markdown changed during indexing, retry the query")?;
                if memora_storage::sensitive(&src) {
                    self.coverage.skipped_sensitive += 1;
                    continue;
                }
                let doc = Document::parse(&src, &path);
                self.coverage.markdown_parsed += 1;
                changes.parsed.push(path.clone());
                doc
            };
            for (index, section) in doc.sections.iter().enumerate() {
                let mut node = Entity::new(
                    doc.key(&path, index),
                    &section.kind,
                    &section.label,
                    &path,
                    section.line,
                );
                node.end_line = Some(section.end);
                node.text.clone_from(&section.text);
                if !section.anchor.is_empty() {
                    node.aliases.push(format!("{path}#{}", section.anchor));
                }
                let id = self.insert(node);
                if index != 0 {
                    let owner = self.ids[&doc.key(&path, section.parent)];
                    let relation = match section.kind.as_str() {
                        "rule" => "DECLARES",
                        "step" => "HAS_STEP",
                        _ => "CONTAINS",
                    };
                    self.connect(
                        owner,
                        id,
                        Evidence::new(relation, &path, section.line, "markdown_structure"),
                    );
                }
            }
            self.documents.insert(path, doc);
        }
        Ok(changes)
    }

    // Never upgrade the projection's read transaction to a write. Concurrent
    // readers can share a snapshot. A late writer must not overwrite a newer
    // version, resurrect a removed file or cascade-delete another model batch.
    pub(super) fn cache_documents(
        &self,
        db: &Connection,
        project: &str,
        changes: CacheChanges,
    ) -> Result<()> {
        if !changes.stale && changes.parsed.is_empty() {
            return Ok(());
        }
        let tx =
            rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(&format!("DELETE {STALE}"), params![project, PARSER_VERSION])?;
        {
            let mut write = tx.prepare(
                "INSERT OR IGNORE INTO graph_markdown(project,path,digest,parser,document)
                 SELECT ?1,?2,?3,?4,?5 WHERE EXISTS
                 (SELECT 1 FROM code_file WHERE project=?1 AND path=?2 AND digest=?3)",
            )?;
            for path in changes.parsed {
                write.execute(params![
                    project,
                    path,
                    self.digests[&path],
                    PARSER_VERSION,
                    serde_json::to_string(&self.documents[&path])?
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// Give the opt-in local model only visible prose and inline code. Preserve
/// line numbers so every proposed relationship can be checked independently.
pub(super) fn prose(src: &str) -> (Vec<(usize, String)>, usize) {
    let offsets: Vec<_> = src.match_indices('\n').map(|p| p.0).collect();
    let mut out = std::collections::BTreeMap::<usize, String>::new();
    let mut skip = 0usize;
    for (event, range) in Parser::new_ext(src, options()).into_offset_iter() {
        match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::MetadataBlock(_) | Tag::Image { .. } | Tag::HtmlBlock,
            ) => skip += 1,
            Event::End(
                TagEnd::CodeBlock | TagEnd::MetadataBlock(_) | TagEnd::Image | TagEnd::HtmlBlock,
            ) => skip = skip.saturating_sub(1),
            Event::Text(ref value) | Event::Code(ref value) if skip == 0 => {
                let line = offsets.partition_point(|&offset| offset < range.start) + 1;
                let text = if matches!(event, Event::Code(_)) {
                    inline_code(&src[range], value)
                } else {
                    value.as_ref()
                };
                for (delta, part) in text.split('\n').enumerate() {
                    out.entry(line + delta)
                        .or_default()
                        .push_str(part.trim_end_matches('\r'));
                }
            }
            _ => {}
        }
    }
    let mut lines = Vec::new();
    let mut split_lines = 0;
    for (line, text) in out {
        if text.trim().is_empty() || memora_storage::sensitive(&text) {
            continue;
        }
        if text.len() <= MAX_PROSE_BYTES {
            lines.push((line, text));
            continue;
        }
        split_lines += 1;
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let (part, next) = rest.split_at(rest.floor_char_boundary(MAX_PROSE_BYTES));
            if !part.trim().is_empty() {
                lines.push((line, part.to_owned()));
            }
            rest = next;
        }
    }
    (lines, split_lines)
}
