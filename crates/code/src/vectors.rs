//! The queue holds row IDs, never the entire repository. Read at most one
//! request of source text and release the SQLite cursor before inference.
use super::CodeIndex;
use anyhow::{Result, ensure};
use memora_model::{self as embedding, MODEL, Settings};
use memora_storage::sensitive;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_BATCH: usize = 8;

pub(super) fn chunk_input(path: &str, name: &str, prefix: &str, body: &str) -> String {
    format!("{path} {name}\n{prefix}\n{body}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Demand,
    Changed,
    Recent,
    Overview,
    Modules,
    Brief,
    Remaining,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct VectorProgress {
    pub chunks: usize,
    pub modules: usize,
    pub chunk_vectors: usize,
    pub module_vectors: usize,
    pub skipped: usize,
    pub symbol_vectors: usize,
    pub covered_symbols: usize,
    pub pending_chunks: usize,
}

#[derive(Clone, Copy, Debug)]
enum Row {
    Chunk(i64),
    Module(i64),
}

pub struct VectorQueue<'a> {
    db: &'a Connection,
    project: &'a str,
    pending: VecDeque<(Priority, Row)>,
    progress: VectorProgress,
}

#[derive(Default)]
pub(super) struct Retained(HashMap<blake3::Hash, Vec<u8>>);

impl Retained {
    pub fn lookup(
        &self,
        path: &str,
        name: &str,
        chunk: &crate::chunk::Chunk,
    ) -> (Option<&[u8]>, Option<&'static str>) {
        if !self.0.is_empty() {
            let input = chunk_input(path, name, &chunk.prefix, &chunk.body);
            if let Some(bytes) = self.0.get(&blake3::hash(input.as_bytes())) {
                return (Some(bytes), Some(MODEL));
            }
        }
        (None, None)
    }
}

impl CodeIndex<'_> {
    // This map lives only for the duration of a single file replacement in
    // the current transaction. Deleted files cannot seed a different project.
    pub(super) fn file_vectors(&self, path: &str) -> Result<Retained> {
        let mut stmt = self.db.prepare_cached(
            "SELECT s.qualified,c.prefix,c.body,c.vector FROM code_file f
             JOIN code_symbol s ON s.file=f.id JOIN code_chunk c ON c.symbol=s.id
             WHERE f.project=? AND f.path=? AND c.model=? AND length(c.vector)=?",
        )?;
        let mut rows = stmt.query(params![
            self.project,
            path,
            MODEL,
            (embedding::DIM * 4) as i64
        ])?;
        let mut vectors = HashMap::new();
        while let Some(r) = rows.next()? {
            let text = chunk_input(
                path,
                r.get_ref(0)?.as_str()?,
                r.get_ref(1)?.as_str()?,
                r.get_ref(2)?.as_str()?,
            );
            if !sensitive(&text) {
                vectors.insert(blake3::hash(text.as_bytes()), r.get(3)?);
            }
        }
        Ok(Retained(vectors))
    }

    /// Changed files get all their missing chunks first. On a new project
    /// cover a representative chunk per file before filling in long bodies.
    pub fn vector_queue(&self, changed: &[String], recent: &[&str]) -> Result<VectorQueue<'_>> {
        let mut pending = Vec::new();
        let mut progress = VectorProgress::default();
        let changed = changed.iter().map(String::as_str).collect::<HashSet<_>>();
        let mut chunks = self.db.prepare(
            "SELECT f.id,f.path,c.id,c.model IS ?2 AND length(c.vector)=?3
             FROM code_file f JOIN code_symbol s ON s.file=f.id JOIN code_chunk c ON c.symbol=s.id
             WHERE f.project=?1 ORDER BY f.id,c.id",
        )?;
        let mut rows = chunks.query(params![self.project, MODEL, (embedding::DIM * 4) as i64])?;
        let mut last = None;
        while let Some(r) = rows.next()? {
            progress.chunks += 1;
            let file = r.get::<_, i64>(0)?;
            let first = last.replace(file) != Some(file);
            if r.get::<_, Option<bool>>(3)? == Some(true) {
                progress.chunk_vectors += 1;
                continue;
            }
            let path = r.get_ref(1)?.as_str()?;
            let priority = if changed.contains(path) {
                Priority::Changed
            } else if first && recent.contains(&path) {
                Priority::Recent
            } else if first {
                Priority::Overview
            } else {
                Priority::Remaining
            };
            pending.push((priority, Row::Chunk(r.get(2)?)));
        }
        if self.has_modules()? {
            let mut modules = self.db.prepare(
                "SELECT id,model IS ?2 AND length(vector)=?3
                 FROM code_module WHERE project=?1 ORDER BY id",
            )?;
            let mut rows =
                modules.query(params![self.project, MODEL, (embedding::DIM * 4) as i64])?;
            while let Some(r) = rows.next()? {
                progress.modules += 1;
                if r.get::<_, Option<bool>>(1)? == Some(true) {
                    progress.module_vectors += 1;
                } else {
                    pending.push((Priority::Modules, Row::Module(r.get(0)?)));
                }
            }
        }
        pending.sort_by_key(|(priority, _)| *priority);
        Ok(VectorQueue {
            db: self.db,
            project: self.project,
            pending: pending.into(),
            progress,
        })
    }

    pub fn embed(&self) -> Result<usize> {
        let port = Settings::read(self.db)?.embedding;
        let client = embedding::client(90);
        let mut queue = self.vector_queue(&[], &[])?;
        let before = queue.progress.chunk_vectors;
        while queue.priority().is_some() {
            queue.step(MAX_BATCH, |texts| embedding::encode(&client, port, texts))?;
        }
        Ok(queue.progress.chunk_vectors - before)
    }
}

impl VectorQueue<'_> {
    pub fn priority(&self) -> Option<Priority> {
        self.pending.front().map(|(p, _)| *p)
    }

    pub fn progress(&self) -> VectorProgress {
        self.progress
    }

    /// Commit a single priority group, up to the requested limit. One edit
    /// should never wait for a batch of unrelated, possibly long passages.
    /// On error the same batch remains at the front.
    pub fn step(
        &mut self,
        limit: usize,
        encode: impl FnOnce(&[&str]) -> Result<Vec<embedding::Unit>>,
    ) -> Result<()> {
        let mut inputs = Vec::new();
        let mut next = self.progress;
        let size = self
            .pending
            .iter()
            .take(limit.clamp(1, MAX_BATCH))
            .take_while(|(priority, _)| Some(*priority) == self.priority())
            .count();
        for &(_, row) in self.pending.iter().take(size) {
            let entry = match row {
                Row::Chunk(id) => self
                    .db
                    .prepare_cached(
                        "SELECT f.path,f.digest,s.qualified,c.prefix,c.body FROM code_chunk c
                         JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
                         WHERE f.project=? AND c.id=?",
                    )?
                    .query_row(params![self.project, id], |r| {
                        let path: String = r.get(0)?;
                        let text = chunk_input(
                            &path,
                            r.get_ref(2)?.as_str()?,
                            r.get_ref(3)?.as_str()?,
                            r.get_ref(4)?.as_str()?,
                        );
                        Ok((path, r.get::<_, String>(1)?, text))
                    })
                    .optional()?,
                Row::Module(id) => self
                    .db
                    .prepare_cached(
                        "SELECT path,summary FROM code_module WHERE project=? AND id=?",
                    )?
                    .query_row(params![self.project, id], |r| {
                        let path: String = r.get(0)?;
                        let summary: String = r.get(1)?;
                        let text = format!("{path}\nResponsibilities: {summary}");
                        Ok((path, summary, text))
                    })
                    .optional()?,
            };
            let Some((path, stamp, text)) = entry else {
                anyhow::bail!("code index changed");
            };
            if sensitive(&text) {
                next.skipped += 1;
            } else {
                inputs.push((row, path, stamp, text));
            }
        }
        if !inputs.is_empty() {
            let texts = inputs.iter().map(|i| i.3.as_str()).collect::<Vec<_>>();
            let vectors = encode(&texts)?;
            ensure!(vectors.len() == inputs.len(), "missing code vectors");
            let tx = self.db.unchecked_transaction()?;
            for ((row, path, stamp, _), vector) in inputs.into_iter().zip(vectors) {
                let written = match row {
                    Row::Chunk(id) => {
                        next.chunk_vectors += 1;
                        tx.prepare_cached(
                            "UPDATE code_chunk SET vector=?,model=? WHERE id=? AND symbol IN
                            (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
                             WHERE f.project=? AND f.path=? AND f.digest=?)",
                        )?
                        .execute(params![
                            vector.bytes(),
                            MODEL,
                            id,
                            self.project,
                            path,
                            stamp
                        ])?
                    }
                    Row::Module(id) => {
                        next.module_vectors += 1;
                        tx.prepare_cached(
                            "UPDATE code_module SET vector=?,model=?
                             WHERE id=? AND project=? AND path=? AND summary=?",
                        )?
                        .execute(params![
                            vector.bytes(),
                            MODEL,
                            id,
                            self.project,
                            path,
                            stamp
                        ])?
                    }
                };
                ensure!(written == 1, "code index changed during inference");
            }
            tx.commit()?;
        }
        self.pending.drain(..size);
        self.progress = next;
        Ok(())
    }
}
