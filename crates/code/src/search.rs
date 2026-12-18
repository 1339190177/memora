mod dispatch;
mod expand;
mod first;
use super::{CodeIndex, digest, read};
use anyhow::{Result, ensure};
pub use dispatch::Dispatch;
use expand::Intent;
use first::Goal;
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

#[derive(Serialize, Clone, Debug)]
pub struct Location {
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
#[derive(Serialize, Debug)]
pub struct Expansion {
    pub path: String,
    pub name: String,
    pub call_line: usize,
    pub resolution: String,
    pub confidence: f32,
    pub direction: &'static str,
}

#[derive(Serialize, Debug)]
pub struct Hit {
    #[serde(flatten)]
    pub location: Location,
    pub snippet: String,
    pub snippet_start: usize,
    pub snippet_end: usize,
    pub calls: Vec<String>,
    pub callers: Vec<Location>,
    pub callees: Vec<Location>,
    pub expanded_from: Option<Expansion>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dispatches: Vec<Dispatch>,
    pub semantic: bool,
    pub offline: bool,
    pub stale: Vec<String>,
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

fn han(c: char) -> bool {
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
fn query(task: &str) -> String {
    terms(task)
        .split_whitespace()
        .filter(|t| {
            t.len() > 1
                && !matches!(
                    *t,
                    "how"
                        | "the"
                        | "does"
                        | "for"
                        | "an"
                        | "to"
                        | "where"
                        | "are"
                        | "from"
                        | "this"
                        | "why"
                        | "in"
                        | "is"
                        | "and"
                        | "of"
                        | "when"
                        | "on"
                        | "with"
                        | "which"
                        | "在哪里"
                        | "哪里"
                        | "如何"
                        | "什么"
                        | "为什么"
                        | "一个"
                        | "没有"
                )
        })
        .take(64)
        .map(|s| format!("\"{s}\""))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[derive(Default)]
struct Candidate {
    score: f32,
    link_score: f32,
    route_score: f32,
    endpoint: bool,
    action: Option<f32>,
    anchor: Option<f32>,
    via: Option<Expansion>,
    lexical: Option<usize>,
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
impl CodeIndex<'_> {
    #[cfg(feature = "local-model")]
    fn semantic(&self, task: &str, goal: &Goal, scores: &mut Scores) -> Result<Option<()>> {
        use memora_memory::{embedding, models};
        let mut stmt=self.db.prepare("SELECT s.id,c.vector,c.id FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON s.file=f.id WHERE f.project=? AND c.model=? ORDER BY c.id")?;
        let args = params![self.project, embedding::MODEL];
        if memora_memory::sensitive(task) || !stmt.exists(args)? {
            return Ok(None);
        }
        let prompt = |part: &str| {
            format!(
                "Instruct: Given a programming question, retrieve the source code that implements the requested behavior.\nQuery: {part}"
            )
        };
        let mut prompts = vec![prompt(task)];
        if let Some(action) = goal.action {
            prompts.push(prompt(action));
        }
        if let Some(anchor) = goal.anchor {
            prompts.push(prompt(anchor));
        }
        let vectors = embedding::encode(
            &embedding::client(5),
            models::Settings::read(self.db)?.embedding,
            &prompts.iter().map(String::as_str).collect::<Vec<_>>(),
        )?;
        let q = &vectors[0];
        let mut rows = stmt.query(args)?;
        while let Some(r) = rows.next()? {
            let blob = r.get_ref(1)?.as_blob()?;
            if let Some(s) = q.similarity(blob)
                && s >= 0.3
            {
                let candidate = scores.entry(r.get(0)?).or_default();
                for (slot, v) in [&mut candidate.action, &mut candidate.anchor]
                    .into_iter()
                    .zip(&vectors[1..])
                {
                    if let Some(score) = v.similarity(blob) {
                        *slot = Some(slot.unwrap_or(-1.).max(score));
                    }
                }
                if candidate.similarity.is_none_or(|best| s > best) {
                    candidate.similarity = Some(s);
                    candidate.semantic_chunk = Some(r.get(2)?);
                }
            }
        }
        Ok(Some(()))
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
            .take(12)
            .map(|s| s.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        if tokens.is_empty() {
            return Ok(());
        }
        let mut stmt = self.db.prepare(
            "SELECT s.id,s.name,f.path FROM code_file f JOIN code_symbol s ON s.file=f.id
            WHERE f.project=? AND s.kind IN ('function','type','enum','interface','macro')",
        )?;
        let mut rows = stmt.query([self.project])?;
        while let Some(r) = rows.next()? {
            let id = r.get(0)?;
            let name = r.get_ref(1)?.as_str()?.to_ascii_lowercase();
            if tokens.contains(&name) {
                let c = scores.entry(id).or_default();
                c.identifier = Some(name);
                c.identifier_score = 1.25;
            } else if let Some(c) = scores.get_mut(&id)
                && let Some(stem) = Path::new(r.get_ref(2)?.as_str()?)
                    .file_stem()
                    .and_then(|s| s.to_str())
                && tokens.contains(&stem.to_ascii_lowercase())
            {
                c.identifier = Some(stem.to_string());
                c.identifier_score = 0.55;
            }
        }
        Ok(())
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
        self.ensure_index()?;
        let mut scores = Scores::new();
        let mut exact=self.db.prepare("SELECT s.id FROM code_symbol s JOIN code_file f ON s.file=f.id WHERE f.project=? AND (s.name=?2 OR s.qualified=?2)")?;
        for id in exact.query_map(params![self.project, task], |r| r.get::<_, i64>(0))? {
            scores.entry(id?).or_default().exact = true;
        }
        let mut verified = HashMap::new();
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
        let q = query(task);
        if !q.is_empty() {
            // Score the complete symbol once. Separate chunk matches choose
            // the preview without letting long functions vote repeatedly.
            let mut symbols = self.db.prepare(
                "SELECT s.id FROM code_terms JOIN code_symbol s ON s.id=code_terms.rowid
                JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150",
            )?;
            for (i, id) in symbols
                .query_map(params![self.project, q], |r| r.get::<_, i64>(0))?
                .enumerate()
            {
                scores.entry(id?).or_default().lexical = Some(i + 1);
            }
            let mut stmt = self.db.prepare(
                "SELECT s.id,c.id FROM code_passages JOIN code_chunk c ON c.id=code_passages.rowid
                JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
                WHERE f.project=? AND code_passages MATCH ?
                ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600",
            )?;
            for pair in stmt.query_map(params![self.project, q], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })? {
                let (id, chunk) = pair?;
                if let Some(c) = scores.get_mut(&id) {
                    c.lexical_chunk.get_or_insert(chunk);
                }
            }
        }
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
        let intent = Intent::detect(task);
        let goal = if self.expand && hints.is_empty() && !scores.values().any(|c| c.exact) {
            Goal::parse(task, intent)
        } else {
            Goal::default()
        };
        #[cfg(feature = "local-model")]
        let (semantic, offline) = if semantic {
            match self.semantic(task, &goal, &mut scores) {
                Ok(ok) => (ok.is_some(), false),
                Err(_) => (false, true),
            }
        } else {
            (false, false)
        };
        #[cfg(not(feature = "local-model"))]
        let (semantic, offline) = {
            let _ = semantic;
            (false, false)
        };
        self.identifiers(task, &mut scores)?;
        if self.expand {
            self.call_sites(task, &mut scores)?;
        }
        let mut dense = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.similarity?)))
            .collect::<Vec<_>>();
        dense.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let ranks = dense
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i + 1))
            .collect::<HashMap<_, _>>();
        // Reciprocal ranks are comparable across BM25 and cosine scales.
        let rr = |rank: usize| 10. / (9. + rank as f32);
        for (id, c) in &mut scores {
            c.score = if c.exact { 10. } else { 0. }
                + c.lexical.map_or(0., rr)
                + ranks.get(id).map_or(0., |&r| 1.5 * rr(r))
                + c.boost * 2.5
                + c.identifier_score
                + if c.site { 0.8 } else { 0. };
        }
        if self.expand {
            self.expand_calls(&mut scores, &mut verified, intent)?;
        }
        let dispatches = if self.expand {
            self.dispatches(task, &mut scores, &mut verified)?
        } else {
            vec![]
        };
        let mut ranked = scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score.max(c.route_score), id))
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut preferred = None;
        if self.expand {
            self.diversify(&mut ranked, &scores, &mut verified)?;
            if goal.anchor.is_some() {
                if let Some((seed, target)) = self.test_callee(&mut scores, &mut verified)? {
                    preferred = Some((target, "test_callee"));
                    first::promote(&mut ranked, seed);
                    first::promote(&mut ranked, target);
                }
            } else if goal.backend || goal.action.is_some() {
                // Reorder the shortlist only. A server request can override
                // the UI entry, but generic questions need endpoint support.
                let shortlist = ranked.iter().take(8).map(|(_, id)| (*id, &scores[id]));
                let route = shortlist.clone().find(|(_, c)| {
                    c.endpoint
                        && (c.similarity.is_some_and(|s| s >= 0.5) || (!semantic && goal.backend))
                });
                let focused = shortlist
                    .filter(|(_, c)| {
                        c.via
                            .as_ref()
                            .is_some_and(|v| v.direction == "callee" && v.confidence >= 0.6)
                    })
                    .filter(|(_, c)| c.action.unwrap_or(0.) >= 0.55)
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
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.calls
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.id=?",
        )?;
        let mut passage = self.db.prepare(
            "SELECT first_line,last_line,body FROM code_chunk WHERE symbol=?1
            ORDER BY (?2 BETWEEN first_line AND last_line) DESC,(id=?3) DESC, id LIMIT 1",
        )?;
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        for (_, id) in ranked {
            let mut rows = stmt.query(params![self.project, id])?;
            let Some(row) = rows.next()? else { continue };
            let location = location(row)?;
            if !verify(&mut verified, root, &location.path, row.get(5)?)? {
                continue;
            }
            let mut incoming = Vec::new();
            let mut outgoing = Vec::new();
            for link in self.neighbors(id, &mut verified, &scores, intent)? {
                let group = if link.incoming {
                    &mut incoming
                } else {
                    &mut outgoing
                };
                if group.len() < 8 {
                    group.push(link.loc);
                }
            }
            let c = scores.get_mut(&id).unwrap();
            let branch = dispatches.iter().find(|p| {
                p.dispatcher.path == location.path
                    && p.dispatcher.start == location.start
                    && p.dispatcher.name == location.name
            });
            let focus = c
                .references
                .first()
                .map(|r| r.line as i64)
                .or_else(|| branch.map(|p| p.branch_line as i64))
                .or_else(|| {
                    c.via
                        .as_ref()
                        .filter(|via| via.direction == "caller" && (c.exact || c.lexical.is_none()))
                        .map(|via| via.call_line as i64)
                });
            let best = if c.exact {
                None
            } else if c.lexical <= ranks.get(&id).copied() {
                c.lexical_chunk.or(c.semantic_chunk)
            } else {
                c.semantic_chunk.or(c.lexical_chunk)
            };
            let (start, end, snippet) = passage.query_row(params![id, focus, best], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get(2)?))
            })?;
            hits.push(Hit {
                location,
                snippet,
                snippet_start: start as usize,
                snippet_end: end as usize,
                calls: serde_json::from_str(&row.get::<_, String>(6)?)?,
                callers: incoming,
                callees: outgoing,
                expanded_from: c.via.take(),
                implementation_basis: preferred
                    .filter(|(target, _)| *target == id)
                    .map(|(_, basis)| basis),
                identifier: c.identifier.take(),
                lexical_rank: c.lexical,
                similarity: c.similarity,
                references: std::mem::take(&mut c.references),
            });
            if hits.len() == limit {
                break;
            }
        }
        let mut stale = verified
            .into_iter()
            .filter_map(|(path, valid)| (!valid).then_some(path))
            .collect::<Vec<_>>();
        stale.sort();
        Ok(Results {
            hits,
            dispatches,
            semantic,
            offline,
            stale,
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
        resolution: None,
        confidence: None,
    })
}

// Check the working tree once per file. Stale rows must not supply coordinates,
// previews or incoming calls. The index itself is refreshed explicitly.
fn verify(
    cache: &mut HashMap<String, bool>,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<bool> {
    if let Some(src) = cache.get(path) {
        return Ok(*src);
    }
    let src = read(root, path)?.filter(|s| digest(s) == hash);
    let valid = src.is_some();
    cache.insert(path.into(), valid);
    Ok(valid)
}

#[derive(Serialize, Debug)]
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
    fn ensure_index(&self) -> Result<()> {
        ensure!(
            self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_chunk')",
                [],
                |r| r.get::<_, bool>(0)
            )? && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=? AND digest LIKE 'v5:%')",
                [self.project],
                |r| r.get::<_, bool>(0)
            )?,
            "run code-index in this Git project first"
        );
        Ok(())
    }

    /// Only resolved local bindings. Check both endpoints before exposing
    /// line numbers, including unchanged files with obsolete dependencies.
    pub fn dependencies(&self, path: &str) -> Result<Dependencies> {
        self.ensure_index()?;
        let mut cache = HashMap::new();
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
        let mut stmt = self.db.prepare(
            "SELECT f.path,f.digest,i.line,i.local,i.original,t.path,t.digest
            FROM code_import i JOIN code_file f ON f.id=i.file JOIN code_file t ON t.id=i.target
            WHERE f.project=?1 AND t.project=?1 AND (i.file=?2 OR i.target=?2)
            ORDER BY f.path,i.line,i.local,t.path",
        )?;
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
            if edge.source == path {
                result.imports.push(edge)
            } else {
                result.imported_by.push(edge)
            }
        }
        result.stale = cache
            .into_iter()
            .filter_map(|(path, valid)| (!valid).then_some(path))
            .collect();
        result.stale.sort();
        Ok(result)
    }
}
