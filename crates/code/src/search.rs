mod behavior;
mod bilingual;
mod companions;
mod context;
pub use context::{CodeContext, ContextExcerpt};
#[cfg(feature = "local-model")]
mod dense;
mod dispatch;
mod documents;
mod expand;
mod file_rank;
mod first;
mod focus;
mod frames;
#[cfg(feature = "local-model")]
mod frontier;
mod fusion;
mod heading;
mod importers;
mod intent;
pub(crate) use first::upper_class;
pub(crate) use intent::{
    CallPosition, affirmative_prose, compound_identifier, history_keys, task_head,
};
mod language;
mod literal;
#[cfg(feature = "local-model")]
mod matrix;
#[cfg(feature = "local-model")]
pub use matrix::VectorCache;
#[cfg(feature = "partial-bench")]
mod partial;
#[cfg(feature = "partial-bench")]
pub use partial::PartialBench;
pub(crate) mod offline;
mod recall;
#[cfg(feature = "local-model")]
mod refine;
mod related;
mod rerank;
mod routing;
mod scope;
mod source;
mod substring;
use super::{CodeIndex, digest, read, tree::visibility::Visibility};
use anyhow::{Result, ensure};
pub use dispatch::Dispatch;
use first::Goal;
use intent::{Intent, Query};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

#[derive(Serialize, Clone, Debug)]
pub struct Location {
    /// Complete working-tree sites for a repeated call, including the primary site.
    #[serde(skip_serializing_if = "crate::single_site")]
    pub call_sites: Vec<crate::CallSite>,

    pub path: String,
    pub name: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    /// Line in the caller, for adjacent definitions only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}
#[derive(Serialize, Clone, Debug)]
pub struct Expansion {
    pub path: String,
    pub name: String,
    pub call_line: usize,
    pub resolution: String,
    pub confidence: f32,
    pub direction: &'static str,
}

#[derive(Serialize, Clone, Debug)]
pub struct Hit {
    #[serde(flatten)]
    pub location: Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Lines from the definition at location.start when the match is deeper in the body.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opening_lines: Vec<String>,
    pub snippet: String,
    pub snippet_start: usize,
    pub snippet_end: usize,
    pub calls: Vec<String>,
    pub callers: Vec<Location>,
    pub callees: Vec<Location>,
    pub expanded_from: Option<Expansion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<Dependency>,
    /// Reason this implementation was preferred before optional model ranking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation_basis: Option<&'static str>,
    pub identifier: Option<String>,
    pub lexical_rank: Option<usize>,
    pub similarity: Option<f32>,
    pub references: Vec<Reference>,
}
#[derive(Serialize, Debug)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub literal_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispatches: Vec<Dispatch>,
    pub semantic: bool,
    pub offline: bool,
    pub stale: Vec<String>,
    #[serde(skip)]
    project: String,
    #[serde(skip)]
    pub(super) full_semantic_weight: bool,
    #[serde(skip)]
    pub(super) checked: HashMap<String, Option<String>>,
    #[serde(skip)]
    pub(super) scored_symbols: Vec<i64>,
    #[serde(skip)]
    pub(super) ranked_symbols: Vec<i64>,
    #[cfg(feature = "partial-bench")]
    #[serde(skip)]
    dense_ranks: HashMap<i64, usize>,
}

#[cfg(feature = "lexical-bench")]
impl Results {
    /// Include both internal rank sequences, which are skipped by JSON output.
    pub fn benchmark_digest(&self) -> Result<String> {
        let data = serde_json::to_vec(&(self, &self.scored_symbols, &self.ranked_symbols))?;
        Ok(blake3::hash(&data).to_hex().to_string())
    }
}
#[cfg(feature = "lexical-bench")]
impl CodeIndex<'_> {
    pub fn with_benchmark_ranks(mut self) -> Self {
        self.trace_ranks = true;
        self
    }
}

/// Preserve identifier boundaries until tokenization, including inline
/// code names, while omitting negated spans and Markdown examples.
pub(crate) fn requested_terms(raw: &str) -> String {
    let query = Query::parse_with_identifiers(raw, true);
    let expanded = crate::dictionary::translate(&query.prose, false);
    terms(&expanded.prompt(&query.prose))
}

// Normalize only conventional type-qualified names. A path, extension or
// arbitrary receiver expression should still go through ordinary retrieval.
fn qualified_method(token: &str) -> Option<String> {
    let token = token.strip_suffix("()").unwrap_or(token);
    if token.contains("::") && token.split("::").all(literal::identifier) {
        return Some(token.to_owned());
    }
    let (owner, member) = token.split_once('.')?;
    (owner.starts_with(char::is_uppercase)
        && literal::identifier(owner)
        && literal::identifier(member))
    .then(|| format!("{owner}::{member}"))
}

impl Results {
    /// For a single qualified method, keep its definition, direct neighbors
    /// and explicit expansions. Other lexical matches remain available by location.
    pub fn defer_secondary_matches(&mut self, query: &str) -> Vec<Location> {
        let Some(name) = qualified_method(query.trim()) else {
            return Vec::new();
        };
        let Some((root, rest)) = self.hits.split_first_mut() else {
            return Vec::new();
        };
        if root.location.name != name
            || root.location.kind != "function"
            || rest.iter().any(|h| h.location.name == name)
        {
            return Vec::new();
        }
        let defer = |hit: &Hit| {
            hit.expanded_from.is_none()
                && hit.imported_from.is_none()
                && hit.references.is_empty()
                && !root
                    .callers
                    .iter()
                    .chain(&root.callees)
                    .any(|loc| loc.name == hit.location.name && loc.path == hit.location.path)
        };
        rest.sort_by_key(defer);
        let count = rest.iter().rev().take_while(|h| defer(h)).count();
        self.hits
            .drain(self.hits.len() - count..)
            .map(|h| h.location)
            .collect()
    }

    /// Restore short definitions, nearby constants and guards preceding partial
    /// matches. Recheck each source once before showing any unindexed lines.
    pub fn complete_functions(&mut self) -> Result<()> {
        let mut sources = HashMap::new();
        for (rank, hit) in self.hits.iter_mut().take(8).enumerate() {
            let loc = &hit.location;
            if loc.start == 0 || loc.end < loc.start || hit.snippet_end < hit.snippet_start {
                continue;
            }
            let (start, end) = match loc.kind.as_str() {
                "constant" if loc.start == loc.end => (
                    loc.start.saturating_sub(2).max(1),
                    loc.end.saturating_add(2),
                ),
                "function" if rank < 3 && loc.end - loc.start < 64 => (loc.start, loc.end),
                "function" if hit.snippet_start > loc.start => (
                    hit.snippet_start.saturating_sub(8).max(loc.start),
                    hit.snippet_end,
                ),
                _ => continue,
            };
            if start == hit.snippet_start && end == hit.snippet_end {
                continue;
            }
            let Some(Some(hash)) = self.checked.get(&loc.path) else {
                continue;
            };
            let entry = sources.entry(&loc.path);
            let src = match entry {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(
                    read(Path::new(&self.project), &loc.path)?.filter(|s| digest(s) == *hash),
                ),
            };
            let Some(src) = src else { continue };
            let body = src
                .lines()
                .skip(start - 1)
                .take(end - start + 1)
                .collect::<Vec<_>>()
                .join("\n");
            if !body.is_empty()
                && body.len() <= 2048
                && !body.lines().any(memora_storage::sensitive)
                && !memora_storage::sensitive(&body)
            {
                hit.snippet_start = start;
                hit.snippet_end = start + body.split('\n').count() - 1;
                hit.snippet = body;
                if start <= loc.start {
                    hit.opening_lines.clear();
                }
            }
        }
        Ok(())
    }

    /// Prefer source over generated copies in interactive code retrieval.
    /// Preserve a generated-only match, explicit paths and requests for bundles.
    pub fn prefer_source(&mut self, query: &str) -> usize {
        let preference = source::SourcePreference::new(query);
        let artifact = |h: &Hit| preference.deprioritize(&h.location.path);
        let names = self
            .hits
            .iter()
            .filter(|h| !artifact(h))
            .map(|h| (h.location.name.clone(), h.location.kind.clone()))
            .collect::<BTreeSet<_>>();
        let duplicate = |h: &Hit| {
            artifact(h) && names.contains(&(h.location.name.clone(), h.location.kind.clone()))
        };
        self.hits.sort_by_key(duplicate);
        self.hits.iter().rev().take_while(|h| duplicate(h)).count()
    }
}

/// A reference found in a local message, not proof the code is unchanged since that message.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Reference {
    pub line: usize,
    pub occurrence: i64,
}
pub struct Hint {
    pub occurrence: i64,
    pub path: String,
    pub line: usize,
    pub weight: f32,
}

pub(crate) fn han(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}
pub(crate) fn terms(s: &str) -> String {
    let mut out = String::new();
    let mut prev = None;
    for c in s.chars() {
        if han(c) {
            out.push(' ');
            if let Some(p) = prev.filter(|&p| han(p)) {
                out.push(p);
            }
            out.push(c);
            out.push(' ');
        } else if c.is_alphanumeric() {
            if c.is_uppercase() && prev.is_some_and(char::is_lowercase) {
                out.push(' ');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(' ');
        }
        prev = Some(c);
    }
    out
}
fn function_word(word: &str) -> bool {
    static WORDS: std::sync::LazyLock<std::collections::HashSet<&str>> =
        std::sync::LazyLock::new(|| include_str!("../data/function-words.txt").lines().collect());
    WORDS.contains(word)
}

pub(super) fn query_terms(normalized: &str) -> impl Iterator<Item = &str> {
    normalized
        .split_whitespace()
        .filter(|t| t.len() > 1 && !function_word(t))
}

pub(super) fn query(task: &str) -> String {
    // Parts of identifiers, calls and inline code can be function words
    // in prose. Keep their lexical evidence even in mixed questions.
    let mut protected = BTreeSet::new();
    for token in
        task.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.' | ':' | '(' | '`'))
    {
        let token = token.trim_end_matches(['.', ':']);
        if intent::compound_identifier(token)
            || token.contains(['.', '(', '`'])
            || token.contains("::")
        {
            protected.extend(
                terms(token)
                    .split_whitespace()
                    .filter(|w| function_word(w))
                    .map(str::to_owned),
            );
        }
    }
    let normalized = terms(task);
    let mut words = normalized
        .split_whitespace()
        .filter(|t| t.len() > 1 && (!function_word(t) || protected.contains(*t)))
        .collect::<BTreeSet<_>>();
    if words.is_empty() {
        // A bare name can also be a grammatical word.
        words.extend(normalized.split_whitespace().filter(|t| t.len() > 1));
    }
    words
        .into_iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[derive(Default)]
struct Candidate {
    file: Option<i64>,
    test: bool,
    focus: f32,
    score: f32,
    link_score: f32,
    route_score: f32,
    endpoint: bool,
    action: Option<f32>,
    /// Semantic similarity of the described test or starting point.
    anchor: Option<f32>,
    via: Option<Expansion>,
    lexical: Option<usize>,
    gloss: Option<usize>,
    passage: Option<usize>,
    fields: rerank::Fields,
    purpose: f32,
    /// Passage rank of a more specific phrase inside the query.
    anchor_rank: Option<usize>,
    literal: usize,
    named: bool,
    imported_from: Option<Dependency>,
    lexical_chunk: Option<i64>,
    semantic_chunk: Option<i64>,
    similarity: Option<f32>,
    exact: bool,
    site: bool,
    identifier: Option<String>,
    identifier_score: f32,
    boost: f32,
    references: Vec<Reference>,
}

type Scores = HashMap<i64, Candidate>;
#[cfg(feature = "local-model")]
type Pending<'a> = std::thread::ScopedJoinHandle<'a, Result<memora_model::Unit>>;

#[cfg(feature = "local-model")]
fn prompt(task: &str) -> String {
    let compact = focus::Focus::parse(task).map(|f| f.dense());
    let task = compact.as_deref().unwrap_or(task);
    format!(
        "Instruct: Given a programming question, retrieve the source code that implements the requested behavior.\nQuery: {task}"
    )
}

impl CodeIndex<'_> {
    // Pre-migration databases remain searchable until the first refresh.
    fn automatic(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_scope')",
            [],
            |r| r.get::<_, bool>(0),
        )? && self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_scope WHERE project=?)",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?)
    }

    fn request_bodies(&self, requests: &[i64]) -> Result<()> {
        if !self.db.is_autocommit() || self.db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(());
        }
        // Use a very short busy timeout without replacing the host connection's
        // foreground busy handler. Never create a database or record the query.
        // Reuse one writer per thread so hybrid queries do not reopen SQLite.
        const SQL: &str = "WITH current AS (SELECT id FROM code_scope WHERE project=?2)
             UPDATE code_ref SET wanted=1
             WHERE id IN (SELECT value FROM json_each(?1)
                LIMIT max(0,256-(SELECT count(*) FROM code_ref
                    WHERE scope=(SELECT id FROM current) AND wanted=1)))
               AND scope=(SELECT id FROM current) AND wanted=0
               AND EXISTS (SELECT 1 FROM code_vector v WHERE v.id=code_ref.input AND v.vector IS NULL)";
        let payload = serde_json::to_string(requests)?;
        if let Some(path) = self.db.path().filter(|p| !p.is_empty()) {
            thread_local! {
                static WRITER: std::cell::RefCell<Option<(String, rusqlite::Connection)>> =
                    const { std::cell::RefCell::new(None) };
            }
            WRITER.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.as_ref().is_none_or(|(cached, _)| cached != path) {
                    let writer = rusqlite::Connection::open_with_flags(
                        path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                    )?;
                    writer.busy_timeout(std::time::Duration::from_millis(15))?;
                    *slot = Some((path.to_owned(), writer));
                }
                slot.as_ref()
                    .unwrap()
                    .1
                    .execute(SQL, params![payload, self.project])?;
                Ok(())
            })
        } else {
            self.db.execute(SQL, params![payload, self.project])?;
            Ok(())
        }
    }

    #[cfg(feature = "local-model")]
    fn semantic(
        &self,
        task: &str,
        goal: &Goal,
        scores: &mut Scores,
        automatic: bool,
        pending: Option<Pending<'_>>,
    ) -> Result<Option<(memora_model::Unit, f32)>> {
        use memora_model::{self as embedding, Settings};
        if !self.live_backend_matches_scope()? {
            return Ok(None);
        }
        let mut timer = crate::IndexTimer::start();
        // Sorting here also sorts the vector BLOBs during the existence probe.
        // Resolve equal scores explicitly so a different query plan is harmless.
        let manual = "SELECT s.id,c.vector,c.id FROM code_chunk c
             JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON s.file=f.id
             WHERE f.project=?1 AND c.model=?2 AND c.vector IS NOT NULL";
        let brief = "SELECT r.symbol,v.vector,NULL FROM code_ref r
             JOIN code_vector v ON v.id=r.input
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.symbol IS NOT NULL AND v.vector IS NOT NULL";
        let body = "SELECT c.symbol,v.vector,c.id FROM code_ref r
             CROSS JOIN code_vector v ON v.id=r.input CROSS JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.chunk IS NOT NULL AND v.vector IS NOT NULL";
        let sql = if automatic && self.refine {
            format!("{brief} UNION ALL {manual}")
        } else if automatic {
            format!("{brief} UNION ALL {body} UNION ALL {manual}")
        } else {
            manual.into()
        };
        let mut stmt = self.db.prepare(&sql)?;
        let args = params![self.project, embedding::MODEL];
        if memora_storage::sensitive(task) || !stmt.exists(args)? {
            return Ok(None);
        }
        timer.lap("dense.probe", 1);
        let q = if let Some(worker) = pending {
            let unit = worker
                .join()
                .map_err(|_| anyhow::anyhow!("query encoder stopped"))??;
            timer.lap("dense.wait", 1);
            unit
        } else {
            let port = Settings::read(self.db)?.embedding;
            let text = prompt(task);
            let unit = match self.encoder {
                Some(encode) => encode(port, &text)?,
                None => embedding::encode(&embedding::client(5), port, &[&text])?.remove(0),
            };
            timer.lap("dense.encode", 1);
            unit
        };
        let mut briefs = 0;
        let mut dense = dense::Dense::default();
        let matrix_used = automatic
            && self
                .cache
                .and_then(|cache| cache.scan(self, &q, &mut dense))
                .inspect(|&n| briefs = n)
                .is_some();
        if matrix_used {
            // Explicit full vectors without a content fingerprint stay local
            // to the project and are never put in the shared matrix.
            stmt = self.db.prepare(manual)?;
        }
        let mut rows = stmt.query(args)?;
        while let Some(r) = rows.next()? {
            briefs += usize::from(matches!(r.get_ref(2)?, rusqlite::types::ValueRef::Null));
            if let Some(s) = q.similarity(r.get_ref(1)?.as_blob()?) {
                dense.push(r.get(0)?, r.get(2)?, s);
            }
        }
        drop(rows);
        drop(stmt);
        dense.merge(
            scores,
            if self.modules
                || self.refine
                || (matrix_used
                    && self
                        .cache
                        .is_some_and(|cache| cache.exceeds_shortlist_rows()))
            {
                usize::MAX
            } else {
                1536
            },
        );
        let has_action = goal.action.is_some();
        let has_anchor = goal.anchor.is_some();
        if has_action || has_anchor {
            let port = Settings::read(self.db)?.embedding;
            let mut prompts = Vec::new();
            if let Some(action) = goal.action {
                prompts.push(prompt(action));
            }
            if let Some(anchor) = goal.anchor {
                prompts.push(prompt(anchor));
            }
            let texts = prompts.iter().map(String::as_str).collect::<Vec<_>>();
            let extras = match self.encoder {
                Some(encode) => texts
                    .iter()
                    .map(|text| encode(port, text))
                    .collect::<Result<Vec<_>>>()?,
                None => embedding::encode(&embedding::client(5), port, &texts)?,
            };
            // Action and anchor similarities stay on the full vector set. When the
            // resident matrix already holds that set, score it in memory and only
            // stream the project-local manual vectors that the matrix excludes.
            let action = has_action.then(|| &extras[0]);
            let anchor = has_anchor.then(|| &extras[usize::from(has_action)]);
            let matrix_scored = matrix_used
                && self
                    .cache
                    .is_some_and(|cache| cache.score_goals(self, action, anchor, scores).is_some());
            let extra_sql = if matrix_scored { manual } else { sql.as_str() };
            let mut extra_stmt = self.db.prepare(extra_sql)?;
            let mut extra_rows = extra_stmt.query(args)?;
            while let Some(r) = extra_rows.next()? {
                let blob = r.get_ref(1)?.as_blob()?;
                let candidate = scores.entry(r.get(0)?).or_default();
                let mut index = 0;
                if has_action {
                    if let Some(score) = extras[index].similarity(blob) {
                        candidate.action = Some(candidate.action.unwrap_or(-1.).max(score));
                    }
                    index += 1;
                }
                if has_anchor && let Some(score) = extras[index].similarity(blob) {
                    candidate.anchor = Some(candidate.anchor.unwrap_or(-1.).max(score));
                }
            }
        }
        timer.lap("dense.scan", scores.len());
        // A nearest neighbour among the first few scheduled files is weak
        // evidence. Let semantic votes grow with coverage while preserving
        // the full-project lexical ranking and graph during the initial build.
        let weight = if automatic {
            let total = self.db.query_row(
                "SELECT count(*) FROM code_file f JOIN code_symbol s ON s.file=f.id
                    WHERE f.project=?1",
                [self.project],
                |row| row.get::<_, i64>(0),
            )? as usize;
            if briefs < total && !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
                    JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND c.model=?2 AND c.vector IS NOT NULL)",
                args, |row| row.get::<_,bool>(0))? {
                briefs as f32 / total as f32
            } else { 1. }
        } else {
            1.
        };
        timer.lap("dense.coverage", briefs);
        Ok(Some((q, weight)))
    }

    // Preserve identifier spelling before camel-case segmentation. A module
    // or definition named in a question is stronger evidence than a body mention.
    fn identifiers(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let mixed = task.chars().any(han);
        let tokens = task
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|w| {
                w.len() >= 3
                    && (mixed
                        || w.contains('_')
                        || w.chars().skip(1).any(|c| c.is_ascii_uppercase()))
            })
            .map(|s| s.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let mut stems = BTreeSet::new();
        if !scores.values().any(|c| c.exact)
            && let Some(focus) = focus::Focus::parse(task)
        {
            focus.retrieve(self, scores)?;
            stems = focus.stems();
        }
        if tokens.is_empty() && stems.is_empty() {
            return Ok(());
        }
        // Tokens are ASCII. Probe a case-insensitive name index rather than
        // transferring and folding every definition in the project.
        let mut stmt = self.db.prepare_cached(
            "SELECT s.id,s.name FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE s.name COLLATE NOCASE IN (SELECT value FROM json_each(?1))
             AND f.project=?2 AND s.kind IN ('function','type','enum','interface','macro')",
        )?;
        let mut rows = stmt.query(params![serde_json::to_string(&tokens)?, self.project])?;
        let mut counts = HashMap::new();
        while let Some(r) = rows.next()? {
            let name = r.get_ref(1)?.as_str()?.to_ascii_lowercase();
            let c = scores.entry(r.get(0)?).or_default();
            *counts.entry(name.clone()).or_insert(0usize) += 1;
            c.identifier = Some(name);
            c.identifier_score = 1.25;
        }
        // A heading stem can corroborate a retrieved definition. Its
        // contribution is shared across files with the same basename.
        let mut files = self
            .db
            .prepare_cached("SELECT id,path FROM code_file WHERE project=? ORDER BY path")?;
        let mut defs = self.db.prepare_cached("SELECT id FROM code_symbol WHERE file=? AND kind IN ('function','type','enum','interface','macro')")?;
        let mut heading_files = HashMap::<String, Vec<i64>>::new();
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let Some(stem) = Path::new(row.get_ref(1)?.as_str()?)
                .file_stem()
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let lower = stem.to_ascii_lowercase();
            if stems.contains(&lower) {
                heading_files
                    .entry(lower.clone())
                    .or_default()
                    .push(row.get(0)?);
            }
            if tokens.contains(&lower) {
                for id in defs.query_map([row.get::<_, i64>(0)?], |r| r.get::<_, i64>(0))? {
                    if let Some(c) = scores.get_mut(&id?)
                        && c.identifier_score != 1.25
                    {
                        c.identifier = Some(stem.to_string());
                        c.identifier_score = 0.55;
                    }
                }
            }
        }
        for files in heading_files.values() {
            let vote = 1. / files.len() as f32;
            for file in files {
                for id in defs.query_map([file], |r| r.get::<_, i64>(0))? {
                    if let Some(c) = scores.get_mut(&id?) {
                        c.focus += vote;
                    }
                }
            }
        }
        // Repeated names provide weaker module clues than unique identifiers.
        if counts.is_empty() {
            return Ok(());
        }
        for c in scores.values_mut() {
            if c.identifier_score == 1.25
                && let Some(n) = c.identifier.as_ref().and_then(|s| counts.get(s))
            {
                if self.modules {
                    c.identifier_score /= (*n as f32).sqrt();
                } else if *n == 1 {
                    c.identifier_score += 0.5;
                }
            }
        }
        Ok(())
    }

    /// A bare, unambiguous definition already outranks dense candidates.
    /// Never decide visibility here. The ordinary lexical path still checks
    /// Git, digests, imports and neighbors before we accept its first hit.
    #[cfg(feature = "local-model")]
    fn unique_definition(&self, task: &str) -> Result<Option<String>> {
        if !literal::identifier(task) || !self.has_index()? {
            return Ok(None);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path FROM code_symbol s CROSS JOIN code_file f ON f.id=s.file
             WHERE s.name=?1 AND f.project=?2 LIMIT 2",
        )?;
        let mut rows = stmt.query(params![task, self.project])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let path: String = row.get(0)?;
        Ok((!generated(&path) && rows.next()?.is_none()).then_some(path))
    }

    pub fn search(
        &self,
        task: &str,
        limit: usize,
        semantic: bool,
        hints: &[Hint],
    ) -> Result<Results> {
        let task = task.trim();
        ensure!(
            !task.is_empty() && task.len() <= 4096 && (1..=50).contains(&limit),
            "expected a query (1..4096 bytes) and limit 1..50"
        );
        #[cfg(feature = "local-model")]
        if semantic
            && hints.is_empty()
            && !self.modules
            && !self.refine
            && let Some(path) = self.unique_definition(task)?
        {
            let lexical = self.search_inner(task, limit, false, hints, None, None)?;
            if lexical.hits.first().is_some_and(|hit| {
                hit.location.path == path && hit.location.name.rsplit("::").next() == Some(task)
            }) {
                return Ok(lexical);
            }
        }
        // Overlap only the query embedding with Git and full-text retrieval.
        // SQLite stays on the caller, and all results still pass live checks.
        #[cfg(feature = "local-model")]
        if let Some(encode) = self.encoder
            && semantic
            && !memora_storage::sensitive(task)
            && self.has_index()?
            && self.automatic()?
            && self.live_backend_matches_scope().unwrap_or(false)
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_ref r JOIN code_vector v ON v.id=r.input
                WHERE r.scope=(SELECT id FROM code_scope WHERE project=?)
                AND r.symbol IS NOT NULL AND v.vector IS NOT NULL)",
                [self.project],
                |r| r.get::<_, bool>(0),
            )?
            && let Ok(config) = memora_model::Settings::read(self.db)
        {
            let root = Path::new(self.project);
            ensure!(
                root.is_absolute() && root.canonicalize()? == root,
                "project directory changed"
            );
            return std::thread::scope(|scope| {
                let pending = std::thread::Builder::new()
                    .name("memora-code-query".into())
                    .spawn_scoped(scope, move || {
                        encode(
                            config.embedding,
                            &prompt(Query::parse(task).retrieval.trim()),
                        )
                    })
                    .ok();
                self.search_inner(task, limit, semantic, hints, None, pending)
            });
        }
        self.search_inner(
            task,
            limit,
            semantic,
            hints,
            None,
            #[cfg(feature = "local-model")]
            None,
        )
    }

    fn search_inner(
        &self,
        task: &str,
        limit: usize,
        semantic: bool,
        hints: &[Hint],
        original: Option<&Results>,
        #[cfg(feature = "local-model")] pending: Option<Pending<'_>>,
    ) -> Result<Results> {
        let mut timer = crate::IndexTimer::start();
        let query = Query::parse(task);
        let task = query.retrieval.trim();
        if !self.has_index()? {
            let paths = visible_sources(self.project, false)?;
            timer.lap("search.visible", paths.len());
            let result = literal::search(Path::new(self.project), &paths, task, limit);
            timer.lap("search.literal", paths.len());
            return result;
        }
        // Let SQLite read the vector pages directly. This hint only affects
        // this connection. Keep the caller's existing mapping if configured.
        #[cfg(all(feature = "local-model", target_pointer_width = "64"))]
        if semantic
            && self.db.is_autocommit()
            && matches!(
                self.db
                    .query_row("PRAGMA main.mmap_size", [], |r| r.get::<_, i64>(0)),
                Ok(0)
            )
        {
            let _ = self
                .db
                .query_row("PRAGMA main.mmap_size=536870912", [], |_| Ok(()));
        }
        // MCP requests semantic search even on lexical-only indexes. Only
        // automatic vector routing may visit modules across the whole tree.
        let automatic = semantic && self.automatic()?;
        // Pin the revision, both posting lookups and hydrated graph to one
        // snapshot. Keep automatic embedding scheduling on its original path.
        #[cfg(feature = "maxscore")]
        let lexical_snapshot = if self.maxscore.is_some() && !automatic && self.db.is_autocommit() {
            Some(rusqlite::Transaction::new_unchecked(
                self.db,
                rusqlite::TransactionBehavior::Deferred,
            )?)
        } else {
            None
        };
        // Git visibility and lexical scoring are independent. The database
        // stays on this thread. Do not open a source file or follow an alias
        // until the current tracked set and Git ignore rules allow its path.
        let mut scores = Scores::new();
        let paths = Visibility::start(Path::new(self.project), automatic)?;
        let (q, precise) = {
            let mut exact = self.db.prepare(
                "SELECT s.id FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
             WHERE f.project=?1 AND (s.name=?2 OR s.qualified=?2)",
            )?;
            // A leading qualified method stays precise when followed by prose.
            // Keep the full question for passage selection and lexical recall.
            let mut words = task.split_whitespace();
            let leading = words.next().and_then(qualified_method);
            let symbol = leading.as_deref().unwrap_or(task);
            // Keep native dotted symbols and literal names ahead of normalization.
            for key in [task, symbol] {
                for id in exact.query_map(params![self.project, key], |r| r.get::<_, i64>(0))? {
                    scores.entry(id?).or_default().exact = true;
                }
                if !scores.is_empty() || symbol == task {
                    break;
                }
            }
            // An explicit comparison or delegation chain can request two
            // methods in one search. Do not treat ordinary prose as a name.
            if leading.is_some()
                && !scores.is_empty()
                && let Some(other) = words.next().and_then(qualified_method)
                && other != symbol
            {
                for id in exact.query_map(params![self.project, other], |r| r.get::<_, i64>(0))? {
                    scores.entry(id?).or_default().exact = true;
                }
            }
            timer.lap("search.exact", scores.len());
            let q = self::query(task);
            let lookup = self.document_lookup()?;
            timer.record("search.lookup", lookup.label(), 1, 0);
            if !q.is_empty() {
                // Full definitions and individual passages have separate rankings.
                for (i, id) in self.definition_ids(lookup, &q)?.into_iter().enumerate() {
                    scores.entry(id).or_default().lexical = Some(i + 1);
                }
            }
            if original.is_none() && offline::enabled() {
                offline::recall(self.db, self.project, task, &mut scores)?;
            }
            timer.lap("search.definitions", scores.len());
            let precise = self.passages(task, &q, &mut scores)?;
            timer.lap("search.passages", scores.len());
            self.substrings(task, &mut scores)?;
            timer.lap("search.substring", scores.len());
            (q, precise)
        };
        let mut verified = Verified::from_visibility(paths);
        if let Some(first) = original {
            // A ticket crosses HTTP requests. Re-read the original evidence
            // against this request's fresh Git allowlist, including neighbors.
            self.validate_branch(first, &mut verified)?;
        }
        // Locate the original definition through an explicitly imported alias.
        // Changed importers must not transfer a match to an unrelated file.
        let mut aliases = self.db.prepare(
            "SELECT DISTINCT c.target,f.path,f.digest FROM code_import i
             JOIN code_file f ON f.id=i.file JOIN code_symbol s ON s.file=i.file
             JOIN code_call c ON c.caller=s.id AND c.name=i.local AND c.receiver=''
             JOIN code_symbol t ON t.id=c.target AND t.file=i.target
             WHERE f.project=? AND i.local=? AND i.original!=i.local",
        )?;
        let mut rows = aliases.query(params![self.project, task])?;
        while let Some(r) = rows.next()? {
            if verify(
                &mut verified,
                Path::new(self.project),
                r.get_ref(1)?.as_str()?,
                r.get(2)?,
            )? {
                let candidate = scores.entry(r.get(0)?).or_default();
                candidate.identifier = Some(task.into());
                candidate.identifier_score = 2.5;
            }
        }
        timer.lap("search.aliases", scores.len());
        let mut locate = self.db.prepare(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=?1 AND (f.path=?2 OR (instr(?2,'/')=0 AND f.path=(
              SELECT min(path) FROM code_file WHERE project=?1 AND (path=?2 OR substr(path,-length(?2)-1)='/'||?2)
              HAVING count(*)=1)))
            AND ?3 BETWEEN s.first_line AND s.last_line
            ORDER BY s.last_line-s.first_line LIMIT 1",
        )?;
        for hint in hints {
            for id in locate.query_map(params![self.project, hint.path, hint.line as i64], |r| {
                r.get::<_, i64>(0)
            })? {
                let entry = scores.entry(id?).or_default();
                entry.boost = entry.boost.max(hint.weight.clamp(0., 1.));
                let reference = Reference {
                    occurrence: hint.occurrence,
                    line: hint.line,
                };
                if !entry.references.contains(&reference) {
                    entry.references.push(reference);
                }
            }
        }
        timer.lap("search.hints", hints.len());
        // An identifier can contain relationship words (e.g. a test
        // prefix). Its verified definition should expose both directions.
        let exact = scores.values().any(|c| c.exact);
        let intent = if exact { Intent::GENERAL } else { query.intent };
        let prose =
            (!literal::identifier(task) || task.chars().any(han)) && hints.is_empty() && !exact;
        if prose {
            self.function_fields(&q, &mut scores)?;
            timer.lap("search.fields", scores.len());
        }
        let goal = if self.expand && hints.is_empty() && !scores.values().any(|c| c.exact) {
            Goal::parse(&query)
        } else {
            Goal::default()
        };
        #[cfg(feature = "local-model")]
        let (vector, confidence, offline) = if semantic {
            match self.semantic(task, &goal, &mut scores, automatic, pending) {
                Ok(Some((q, w))) => (Some(q), w, false),
                Ok(None) => (None, 0., false),
                Err(_) => (None, 0., true),
            }
        } else {
            (None, 0., false)
        };
        #[cfg(feature = "local-model")]
        let semantic = vector.is_some();
        #[cfg(not(feature = "local-model"))]
        let (semantic, confidence, offline) = {
            let _ = semantic;
            (false, 0., false)
        };
        timer.lap("search.semantic", scores.len());
        self.identifiers(task, &mut scores)?;
        timer.lap("search.identifiers", scores.len());
        if self.expand {
            self.call_sites(task, &mut scores)?;
        }
        let mut dense = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.similarity?)))
            .collect::<Vec<_>>();
        dense.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        #[cfg(feature = "local-model")]
        if automatic
            && !self.modules
            && let Some(q) = vector.as_ref()
        {
            self.diversify_by_module(q, &mut dense, &mut verified)?;
        }
        let ranks = dense
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i + 1))
            .collect::<HashMap<_, _>>();
        let summaries = self.modules && self.has_modules()?;
        if summaries {
            #[cfg(feature = "local-model")]
            let routes = match &vector {
                Some(q) => self.routes(q, &ranks, &mut verified)?,
                None => routing::Routes::default(),
            };
            #[cfg(not(feature = "local-model"))]
            let routes = routing::Routes::default();
            self.purposes(&q, &routes, &ranks, &mut scores)?;
        }
        timer.lap("search.routing", ranks.len());
        #[cfg(feature = "partial-bench")]
        let confidence = if semantic && self.partial.layered {
            confidence.max(0.5)
        } else {
            confidence
        };
        let mut fusion = fusion::Fusion::new(
            confidence,
            automatic
                && semantic
                && prose
                && intent.implementation_only_or_general()
                && goal.anchor.is_none(),
        );
        let pending_phrases =
            self.fuse(&query, &mut scores, &ranks, precise, &mut fusion, limit)?;
        #[cfg(feature = "partial-bench")]
        if self.partial.direct
            && let Some(q) = &vector
        {
            self.recall_modules(q, &mut scores, &mut verified)?;
        }
        timer.lap("search.merge", scores.len());
        if prose {
            self.support_enclosing_functions(&mut scores)?;
        }
        timer.lap("search.fusion", scores.len());
        // Prior alias, ticket or module checks may already have joined Git.
        // Propagate listing errors even if the search returns no candidates.
        verified.allowed.wait()?;
        timer.lap("search.allowlist", verified.allowed.len());
        let mut previews = HashMap::new();
        if self.expand {
            self.expand_calls(
                &mut scores,
                &mut verified,
                intent,
                &mut previews,
                prose.then_some(task),
            )?;
        }
        timer.lap("search.expand", scores.len());
        let dispatches = if self.expand {
            self.dispatches(task, &mut scores, &mut verified)?
        } else {
            vec![]
        };
        timer.lap("search.dispatch", scores.len());
        let mut ranked = scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score.max(c.route_score), id))
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let scored_symbols = if self.trace_ranks {
            ranked.iter().map(|&(_, id)| id).collect()
        } else {
            Vec::new()
        };
        let mut guards = fusion.guards(&ranked, &ranks, &scores, limit);
        timer.lap("search.sort", ranked.len());
        let mut preferred = None;
        let mut behavior = None;
        if self.expand {
            let compare = prose
                && semantic
                && !scores.values().any(|c| c.named)
                && !intent.incoming()
                && goal.anchor.is_none();
            self.diversify_shortlist(
                &mut ranked,
                &scores,
                &mut verified,
                compare.then_some(&query),
            )?;
            if compare && intent.implementation_only_or_general() {
                behavior = self.prefer_behavior(&query, &mut ranked, &mut verified)?;
            }
            if goal.anchor.is_some() {
                if let Some((seed, target)) = self.test_callee(&mut scores, &mut verified)? {
                    preferred = Some((target, "test_callee"));
                    first::promote(&mut ranked, seed);
                    first::promote(&mut ranked, target);
                }
            } else if prose && (intent == Intent::IMPLEMENTATION || goal.action.is_some()) {
                // Only a verified dispatch path can nominate an endpoint.
                let shortlist = ranked.iter().take(8).map(|(_, id)| (*id, &scores[id]));
                let strong_action =
                    first::upper_class(shortlist.clone().filter_map(|(_, c)| c.action));
                let route = shortlist.clone().find(|(_, c)| {
                    c.endpoint
                        && (c.similarity.is_some_and(|s| s.is_finite() && s > 0.)
                            || (!semantic && intent == Intent::IMPLEMENTATION))
                });
                let focused = shortlist
                    .filter(|(_, c)| {
                        c.via.as_ref().is_some_and(|v| {
                            v.direction == "callee" && first::resolved(&v.resolution)
                        })
                    })
                    .filter(|(_, c)| strong_action.contains(c.action))
                    .max_by(|(_, a), (_, b)| a.action.unwrap().total_cmp(&b.action.unwrap()));
                if let Some((target, _)) = route.or(focused) {
                    preferred = Some((
                        target,
                        if route.is_some() {
                            "dispatch"
                        } else {
                            "action_callee"
                        },
                    ));
                    first::promote(&mut ranked, target);
                }
            }
        }
        // A quoted type or a strong passage can outweigh the soft path bonus.
        // Keep the best definition from the requested file first. The ordinary
        // result loop still rejects hidden and stale definitions.
        if prose
            && preferred.is_none()
            && let Some(&(_, id)) = ranked.iter().find(|(_, id)| scores[id].named)
        {
            first::promote(&mut ranked, id);
        }
        // Keep explicit file requests, hints and promoted call pairs together.
        if prose && preferred.is_none() && !scores.values().any(|c| c.named) {
            if self.expand {
                self.traceback(task, &mut ranked, &mut scores, &mut verified)?;
            }
            if self.expand && !intent.incoming() {
                self.heading_types(task, &mut ranked, &mut scores, &mut verified)?;
            }
            if self.expand && limit > 1 && intent.implementation_only_or_general() {
                self.pair_declaration(&mut ranked, &mut scores, &mut verified)?;
                if limit >= 4 {
                    self.related_implementation(task, &mut ranked, &mut scores, &mut verified)?;
                }
            }
            recall::reserve_files(&mut ranked, &scores, limit);
            if self.expand
                && limit >= 5
                && self.shared_type(task, &mut ranked, &mut scores, &mut verified)?
            {
                recall::reserve_files(&mut ranked, &scores, limit);
            }
        }
        if prose
            && intent.has(Intent::TESTS)
            && preferred.is_none()
            && limit >= 4
            && !scores.values().any(|c| c.named)
        {
            recall::balance_tests(&mut ranked, &scores, limit);
        }
        if preferred.is_none() && behavior.is_none() && self.expand {
            fusion::restore(&mut ranked, &guards, &ranks, &pending_phrases, limit);
            fusion.retain_evidence(
                &mut ranked,
                &mut guards,
                &ranks,
                &pending_phrases,
                &scores,
                limit,
            );
        }
        #[cfg(feature = "partial-bench")]
        if preferred.is_none()
            && behavior.is_none()
            && self.expand
            && fusion.shortlist_enabled()
            && !scores.values().any(|c| c.named)
        {
            file_rank::shortlist(&mut ranked, &scores, &ranks, limit);
        }
        timer.lap("search.shortlist", ranked.len());
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.calls
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.id=?",
        )?;
        #[cfg(feature = "local-model")]
        let refine =
            automatic && semantic && self.refine && !ranked.iter().any(|(_, id)| scores[id].exact);
        #[cfg(not(feature = "local-model"))]
        let refine = false;
        let width = if refine { limit.max(48) } else { limit };
        let demand = if refine {
            "(SELECT r.id FROM code_ref r WHERE r.chunk=c.id AND r.input IS NOT NULL AND c.vector IS NULL)"
        } else if automatic && semantic {
            "(SELECT r.id FROM code_ref r JOIN code_vector v ON v.id=r.input
               WHERE r.chunk=c.id AND r.wanted=0 AND v.vector IS NULL AND c.vector IS NULL)"
        } else {
            "NULL"
        };
        let mut passage = self.db.prepare(&format!(
            "SELECT first_line,last_line,body,{demand} FROM code_chunk c WHERE symbol=?1
            ORDER BY (?2 BETWEEN first_line AND last_line) DESC,(id=?3) DESC, id LIMIT 1"
        ))?;
        let mut requests = Vec::new();
        let mut refs = Vec::new();
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        let mut protected = Vec::new();
        let ranked_symbols = if self.trace_ranks {
            ranked.iter().map(|&(_, id)| id).collect()
        } else {
            Vec::new()
        };
        let scoped = prose && scores.values().any(|c| c.named);
        for (_, id) in ranked {
            let mut rows = stmt.query(params![self.project, id])?;
            let Some(row) = rows.next()? else { continue };
            let location = location(row)?;
            if query.excluded_name(&location.name) || (!exact && query.excludes(&location.path)) {
                continue;
            }
            // An explicitly scoped lookup asks for the use in that file.
            // Do not inject a global default from a different module.
            if scoped
                && matches!(location.kind.as_str(), "constant" | "variable")
                && !scores[&id].named
            {
                continue;
            }
            if !verify(&mut verified, root, &location.path, row.get(5)?)? {
                continue;
            }
            if guards.contains(&id) {
                protected.push(location.clone());
            }
            // Fusion always retains the original copy of a duplicate.
            // Preserve its position in both file votes without fetching the
            // passage, summary and graph neighborhood a second time.
            if let Some(hit) = original.and_then(|r| {
                r.hits.iter().find(|h| {
                    h.location.path == location.path
                        && h.location.start == location.start
                        && h.location.name == location.name
                })
            }) {
                hits.push(hit.clone());
                if hits.len() == width {
                    break;
                }
                continue;
            }
            let mut incoming = Vec::new();
            let mut outgoing = Vec::new();
            let links = match previews.remove(&id) {
                Some(verified_links) => verified_links,
                None => self.neighbors(id, &mut verified, &scores, intent)?,
            };
            for link in links {
                let group = if link.incoming {
                    &mut incoming
                } else {
                    &mut outgoing
                };
                if group.len() < 8 {
                    group.push(link.loc);
                }
            }
            let branch_line = dispatches
                .iter()
                .find(|p| {
                    p.dispatcher.path == location.path
                        && p.dispatcher.start == location.start
                        && p.dispatcher.name == location.name
                })
                .map(|p| p.branch_line as i64);
            let c = scores.get_mut(&id).unwrap();
            let focus = c
                .references
                .first()
                .map(|r| r.line as i64)
                .or(branch_line)
                .or_else(|| {
                    c.via
                        .as_ref()
                        .filter(|via| via.direction == "caller" && (c.exact || c.lexical.is_none()))
                        .map(|via| via.call_line as i64)
                });
            let best = if c.exact {
                None
            } else if c.literal > 0
                || c.anchor_rank.is_some()
                || c.lexical <= ranks.get(&id).copied()
            {
                c.lexical_chunk.or(c.semantic_chunk)
            } else {
                c.semantic_chunk.or(c.lexical_chunk)
            };
            let (start, end, snippet, request) =
                passage.query_row(params![id, focus, best], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                })?;
            if refine {
                refs.push(request);
            } else if hits.len() < 8
                && let Some(id) = request
            {
                requests.push(id);
            }
            // Keep entry guards separate from a later match, preserving snippet offsets.
            let mut opening_lines = Vec::new();
            if location.kind == "function" && location.start < start as usize {
                let mut opening = self.db.prepare_cached(
                    "SELECT body FROM code_chunk WHERE symbol=?1 AND first_line=?2 ORDER BY id LIMIT 1",
                )?;
                if let Some(body) = opening
                    .query_row(params![id, location.start as i64], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?
                {
                    let mut remaining = 320;
                    for line in body.lines().take(4.min(start as usize - location.start)) {
                        if line.len() > remaining {
                            break;
                        }
                        remaining -= line.len();
                        opening_lines.push(line.to_owned());
                    }
                }
            }
            hits.push(Hit {
                opening_lines,
                location,
                purpose: if summaries { self.synopsis(id)? } else { None },
                snippet,
                snippet_start: start as usize,
                snippet_end: end as usize,
                calls: serde_json::from_str(&row.get::<_, String>(6)?)?,
                callers: incoming,
                callees: outgoing,
                expanded_from: c.via.take(),
                imported_from: c.imported_from.take(),
                implementation_basis: preferred
                    .or(behavior.map(|id| (id, "behavior")))
                    .filter(|(target, _)| *target == id)
                    .map(|(_, basis)| basis),
                identifier: c.identifier.take(),
                lexical_rank: c.lexical,
                similarity: c.similarity,
                references: std::mem::take(&mut c.references),
            });
            if hits.len() == width {
                break;
            }
        }
        timer.lap("search.results", hits.len());
        #[cfg(feature = "local-model")]
        if refine && let Some(q) = &vector {
            let _ = self.refine_hits(&mut hits, &refs, q);
            hits.truncate(limit);
            let allowed = visible(self.project)?
                .into_iter()
                .collect::<std::collections::HashSet<_>>();
            for (path, hash) in &verified.checked {
                if let Some(hash) = hash {
                    ensure!(
                        allowed.contains(path)
                            && read(root, path)?.is_some_and(|src| digest(&src) == *hash),
                        "source changed during refinement"
                    );
                }
            }
        }
        if !requests.is_empty() {
            // Inference and its scheduling must never block the foreground.
            let _ = self.request_bodies(&requests);
        }
        timer.lap("search.request", requests.len());
        if !scores.values().any(|c| c.exact) {
            self.add_documents(task, limit, &mut verified, &mut hits)?;
        }
        if self.expand
            && prose
            && preferred.is_none()
            && !scores.values().any(|c| c.named)
            && intent.implementation_only_or_general()
            && let Some(hit) = self.assignment(&query, &mut verified)?
        {
            // A verified declaration can lead its own references. Keep
            // unrelated results and the declaration's metadata intact.
            let referenced = hits.first().is_some_and(|h| {
                h.snippet
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == hit.location.name)
            });
            let pos = hits.iter().position(|h| {
                h.location.path == hit.location.path && h.location.start == hit.location.start
            });
            if let Some(i) = pos {
                if referenced {
                    hits[..=i].rotate_right(1);
                }
            } else {
                hits.insert(usize::from(!hits.is_empty() && !referenced), hit);
                hits.truncate(limit);
            }
        }
        if self.expand && prose && semantic && !scoped && limit >= 6 && !intent.incoming() {
            // The evidence planner ranks additions together with all original hits.
            let capacity = if self.evidence_pool { limit + 2 } else { limit };
            self.companions(&query, &mut hits, &mut verified, capacity, &protected)?;
        }
        // Only reorder verified hits, after all membership decisions.
        if automatic
            && semantic
            && self.expand
            && prose
            && !scoped
            && preferred.is_none()
            && behavior.is_none()
            && !intent.has(Intent::TESTS)
            && !intent.has(Intent::IMPACT)
            && !scores.values().any(|c| c.named)
            && (std::env::var("MEMORA_PARTIAL_FUSION").as_deref() == Ok("files")
                || (cfg!(feature = "partial-bench")
                    && std::env::var("MEMORA_PARTIAL_FUSION").as_deref() == Ok("shortlist")))
        {
            let width = limit.min(hits.len());
            file_rank::rank(task, &mut hits[..width]);
        }
        if !exact && !query.excluded_languages.is_empty() {
            hits.retain(|hit| !query.excludes(&hit.location.path));
        }
        if prose
            && semantic
            && !exact
            && !scoped
            && preferred.is_none()
            && behavior.is_none()
            && goal.anchor.is_none()
            && intent.implementation_only_or_general()
            && !scores.values().any(|c| c.exact)
        {
            first::prefer_nested(&mut hits);
        }
        // Explicit targets, exclusions and execution constraints are final.
        query.resolve(&mut hits, root, &verified.checked)?;
        timer.lap("search.documents", hits.len());
        #[cfg(feature = "maxscore")]
        if let Some(tx) = lexical_snapshot {
            tx.commit()?;
        }
        let mut stale = verified
            .checked
            .iter()
            .filter(|(_, valid)| valid.is_none())
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        stale.sort();
        Ok(Results {
            hits,
            literal_only: false,
            dispatches,
            semantic,
            offline,
            stale,
            project: self.project.to_owned(),
            full_semantic_weight: semantic && confidence >= 1.,
            checked: verified.checked,
            scored_symbols,
            ranked_symbols,
            #[cfg(feature = "partial-bench")]
            dense_ranks: ranks,
        })
    }
}

fn location(r: &rusqlite::Row) -> rusqlite::Result<Location> {
    Ok(Location {
        path: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        start: r.get::<_, i64>(3)? as usize,
        end: r.get::<_, i64>(4)? as usize,
        call_line: None,
        call_sites: Vec::new(),
        resolution: None,
        confidence: None,
    })
}

fn generated(path: &str) -> bool {
    path.split('/')
        .any(|p| matches!(p, "generated" | "__generated__"))
}

// Include tracked manifest paths as graph evidence only. Read and verify
// a manifest on demand, never return it as a literal search result.
fn visible(project: &str) -> Result<Vec<String>> {
    visible_sources(project, true)
}

fn visible_sources(project: &str, manifests: bool) -> Result<Vec<String>> {
    let root = Path::new(project);
    ensure!(
        root.is_absolute() && root.canonicalize()? == root,
        "project directory changed"
    );
    Ok(crate::tree::visible(root, manifests)?
        .map(|(paths, _)| paths)
        .unwrap_or_default())
}

struct Verified {
    allowed: Visibility,
    checked: HashMap<String, Option<String>>,
}

impl Verified {
    fn new(paths: Vec<String>) -> Self {
        Self::from_visibility(Visibility::checked(paths))
    }
    fn from_visibility(allowed: Visibility) -> Self {
        Self {
            allowed,
            checked: HashMap::new(),
        }
    }
}

// Check the working tree once per file. Stale rows must not supply coordinates,
// previews or incoming calls. The index itself is refreshed explicitly.
fn verify(cache: &mut Verified, root: &Path, path: &str, hash: String) -> Result<bool> {
    if !cache.allowed.contains(path)? {
        return Ok(false);
    }
    if let Some(src) = cache.checked.get(path) {
        return Ok(src.as_ref() == Some(&hash));
    }
    Ok(verified_source(cache, root, path, hash)?.is_some())
}

fn verified_source(
    cache: &mut Verified,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<Option<String>> {
    if !cache.allowed.contains(path)? {
        return Ok(None);
    }
    let mut timer = crate::IndexTimer::start();
    let src = read(root, path)?.filter(|s| digest(s) == hash);
    timer.lap("verify.read", 1);
    cache
        .checked
        .insert(path.into(), src.as_ref().map(|_| hash));
    Ok(src)
}

#[derive(Serialize, Clone, Debug)]
pub struct Dependency {
    pub source: String,
    pub line: usize,
    pub local: String,
    pub original: String,
    pub target: String,
}

#[derive(Serialize, Debug)]
pub struct Dependencies {
    pub imports: Vec<Dependency>,
    pub imported_by: Vec<Dependency>,
    pub stale: Vec<String>,
}

impl CodeIndex<'_> {
    fn has_index(&self) -> Result<bool> {
        let table = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_chunk')",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if !table {
            return Ok(false);
        }
        let current = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=? AND digest LIKE 'v8:%')",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?;
        if current {
            return Ok(true);
        }
        // A previous parser generation must be refreshed before its rows are
        // searched. An empty project still falls through to literal search.
        let legacy = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=?)",
            [self.project],
            |r| r.get::<_, bool>(0),
        )?;
        if legacy {
            anyhow::bail!("run code-index in this Git project first");
        }
        Ok(false)
    }

    /// Only resolved local bindings. Check both endpoints before exposing
    /// line numbers, including unchanged files with obsolete dependencies.
    pub fn dependencies(&self, path: &str) -> Result<Dependencies> {
        ensure!(
            self.has_index()?,
            "run code-index in this Git project first"
        );
        let mut cache = Verified::new(visible(self.project)?);
        let root = Path::new(self.project);
        let mut result = Dependencies {
            imports: vec![],
            imported_by: vec![],
            stale: vec![],
        };
        let mut current = self
            .db
            .prepare("SELECT id,digest FROM code_file WHERE project=? AND path=?")?;
        let mut rows = current.query(params![self.project, path])?;
        let Some(row) = rows.next()? else {
            anyhow::bail!("file not indexed in this project")
        };
        let file: i64 = row.get(0)?;
        if !verify(&mut cache, root, path, row.get(1)?)? {
            result.stale.push(path.into());
            return Ok(result);
        }
        // A Go import is a package, not a file. Report only files with a
        // resolved call and require the matching module manifest to be live.
        let mut stmt = self.db.prepare(if path.ends_with(".go") {
            "SELECT DISTINCT f.path,f.digest,i.line,i.local,c.name,t.path,t.digest,m.path,m.digest
             FROM code_import i JOIN code_file f ON f.id=i.file
             JOIN code_symbol s ON s.file=i.file JOIN code_call c ON c.caller=s.id AND c.receiver=i.local
             JOIN code_symbol d ON d.id=c.target JOIN code_file t ON t.id=d.file
             LEFT JOIN code_file m ON m.id=c.declared
             WHERE ((c.resolution='go_import' AND m.project=?1)
                OR (c.resolution='explicit_import' AND c.declared IS NULL AND i.target=t.id))
             AND f.project=?1 AND t.project=?1
             AND (i.file=?2 OR t.id=?2) ORDER BY f.path,i.line,i.local,c.name"
        } else {
            "SELECT f.path,f.digest,i.line,i.local,i.original,t.path,t.digest,NULL,NULL
             FROM code_import i JOIN code_file f ON f.id=i.file JOIN code_file t ON t.id=i.target
             WHERE f.project=?1 AND t.project=?1 AND (i.file=?2 OR i.target=?2)
             ORDER BY f.path,i.line,i.local,t.path"
        })?;
        let mut rows = stmt.query(params![self.project, file])?;
        while let Some(r) = rows.next()? {
            let edge = Dependency {
                source: r.get(0)?,
                line: r.get::<_, i64>(2)? as usize,
                local: r.get(3)?,
                original: r.get(4)?,
                target: r.get(5)?,
            };
            if !verify(&mut cache, root, &edge.source, r.get(1)?)?
                || !verify(&mut cache, root, &edge.target, r.get(6)?)?
            {
                continue;
            }
            if let Some(manifest) = r.get_ref(7)?.as_str_or_null()?
                && !verify(&mut cache, root, manifest, r.get(8)?)?
            {
                continue;
            }
            if edge.source == path {
                result.imports.push(edge)
            } else {
                result.imported_by.push(edge)
            }
        }
        result.stale = cache
            .checked
            .into_iter()
            .filter_map(|(path, valid)| valid.is_none().then_some(path))
            .collect();
        result.stale.sort();
        Ok(result)
    }
}
