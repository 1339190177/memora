use super::{CodeIndex, digest, read};
use anyhow::{Result, ensure};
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
}
#[derive(Serialize, Debug)]
pub struct Hit {
    #[serde(flatten)]
    pub location: Location,
    pub snippet: String,
    pub snippet_start: usize,
    pub calls: Vec<String>,
    pub callers: Vec<Location>,
    pub lexical_rank: Option<usize>,
    pub similarity: Option<f32>,
    pub references: Vec<Reference>,
}
#[derive(Serialize, Debug)]
pub struct Results {
    pub hits: Vec<Hit>,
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
    lexical: Option<usize>,
    similarity: Option<f32>,
    exact: bool,
    boost: f32,
    references: Vec<Reference>,
}

type Scores = HashMap<i64, Candidate>;
impl CodeIndex<'_> {
    #[cfg(feature = "local-model")]
    fn semantic(&self, task: &str, scores: &mut Scores) -> Result<Option<()>> {
        use memora_memory::{embedding, models};
        let mut stmt=self.db.prepare("SELECT s.id,s.vector FROM code_symbol s JOIN code_file f ON s.file=f.id WHERE f.project=? AND s.model=?")?;
        let args = params![self.project, embedding::MODEL];
        if memora_memory::sensitive(task) || !stmt.exists(args)? {
            return Ok(None);
        }
        let text = format!(
            "Instruct: Given a programming question, retrieve the source code that implements the requested behavior.\nQuery: {task}"
        );
        let q = embedding::encode(
            &embedding::client(5),
            models::Settings::read(self.db)?.embedding,
            &[&text],
        )?
        .remove(0);
        let mut rows = stmt.query(args)?;
        while let Some(r) = rows.next()? {
            if let Some(s) = q.similarity(r.get_ref(1)?.as_blob()?)
                && s >= 0.3
            {
                scores.entry(r.get(0)?).or_default().similarity = Some(s);
            }
        }
        Ok(Some(()))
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
        ensure!(
            self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_file')",
                [],
                |r| r.get::<_, bool>(0)
            )? && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM code_file WHERE project=?)",
                [self.project],
                |r| r.get::<_, bool>(0)
            )?,
            "run code-index in this Git project first"
        );
        let mut scores = Scores::new();
        let mut exact=self.db.prepare("SELECT s.id FROM code_symbol s JOIN code_file f ON s.file=f.id WHERE f.project=? AND (s.name=?2 OR s.qualified=?2)")?;
        for id in exact.query_map(params![self.project, task], |r| r.get::<_, i64>(0))? {
            scores.entry(id?).or_default().exact = true;
        }
        let q = query(task);
        if !q.is_empty() {
            let mut stmt = self.db.prepare(
                "SELECT s.id FROM code_terms JOIN code_symbol s ON s.id=code_terms.rowid
                JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150",
            )?;
            for (rank, id) in stmt
                .query_map(params![self.project, q], |r| r.get::<_, i64>(0))?
                .enumerate()
            {
                scores.entry(id?).or_default().lexical = Some(rank + 1);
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
        #[cfg(feature = "local-model")]
        let (semantic, offline) = if semantic {
            match self.semantic(task, &mut scores) {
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
        let mut ranked = scores
            .into_iter()
            .map(|(id, c)| {
                let score = if c.exact { 10. } else { 0. }
                    + c.lexical.map_or(0., rr)
                    + ranks.get(&id).map_or(0., |&r| 1.5 * rr(r))
                    + c.boost * 2.5;
                (score, id, c)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut stmt=self.db.prepare("SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.snippet,s.calls,s.name
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.id=?")?;
        let mut callers = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest
            FROM code_file f JOIN code_symbol s ON f.id=s.file JOIN json_each(s.calls) c
            WHERE f.project=? AND c.value=? AND s.id!=? ORDER BY f.path,s.first_line LIMIT 8",
        )?;
        let mut verified = HashMap::new();
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        for (_, id, c) in ranked {
            let mut rows = stmt.query(params![self.project, id])?;
            let Some(row) = rows.next()? else { continue };
            let location = location(row)?;
            if !verify(&mut verified, root, &location.path, row.get(5)?)? {
                continue;
            }
            let name: String = row.get(8)?;
            let mut incoming = Vec::new();
            let mut refs = callers.query(params![self.project, name, id])?;
            while let Some(r) = refs.next()? {
                let loc = self::location(r)?;
                if verify(&mut verified, root, &loc.path, r.get(5)?)? {
                    incoming.push(loc);
                }
            }
            let source = verified[&location.path].as_ref().unwrap();
            let focus = c.references.first().map_or(location.start, |r| r.line);
            let snippet_start = focus.saturating_sub(3).max(location.start);
            let snippet = source
                .lines()
                .skip(snippet_start - 1)
                .take(location.end - snippet_start + 1)
                .map(|line| {
                    if memora_memory::sensitive(line) {
                        "[redacted]"
                    } else {
                        line
                    }
                })
                .take(24)
                .collect::<Vec<_>>()
                .join("\n")
                .chars()
                .take(1400)
                .collect();
            hits.push(Hit {
                location,
                snippet,
                snippet_start,
                calls: serde_json::from_str(&row.get::<_, String>(7)?)?,
                callers: incoming,
                lexical_rank: c.lexical,
                similarity: c.similarity,
                references: c.references,
            });
            if hits.len() == limit {
                break;
            }
        }
        let mut stale = verified
            .into_iter()
            .filter_map(|(path, valid)| valid.is_none().then_some(path))
            .collect::<Vec<_>>();
        stale.sort();
        Ok(Results {
            hits,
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
    })
}

// Check the working tree once per file. Stale rows must not supply coordinates,
// previews or incoming calls. The index itself is refreshed explicitly.
fn verify(
    cache: &mut HashMap<String, Option<String>>,
    root: &Path,
    path: &str,
    hash: String,
) -> Result<bool> {
    if let Some(src) = cache.get(path) {
        return Ok(src.is_some());
    }
    let src = read(root, path)?.filter(|s| digest(s) == hash);
    let valid = src.is_some();
    cache.insert(path.into(), src);
    Ok(valid)
}
