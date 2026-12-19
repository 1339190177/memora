//! Local Qwen3 retrieval. Only explicit indexing sends record text to loopback.
use crate::{MemoryStore, domain::sensitive, store::SCOPED};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::HashMap;

pub use memora_model::{Client, DIM, MODEL, Unit, client, client_with_timeout, encode};

#[derive(Serialize, Default)]
pub struct Coverage {
    pub indexed: usize,
    pub reused: usize,
    pub skipped: usize,
}
impl MemoryStore {
    pub fn embed(
        &mut self,
        history: bool,
        now: i64,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Coverage> {
        let mut report = Coverage::default();
        let mut pending = Vec::new();
        {
            let mut stmt=self.db.prepare(&format!("{SCOPED} SELECT s.id,s.content,e.digest FROM scoped s LEFT JOIN embedding e ON e.memory_id=s.id AND e.model=?3 WHERE s.status='active' OR (s.status='pending' AND (?4 OR s.id IN(SELECT id FROM brief_item WHERE rank IS NOT NULL))) ORDER BY s.id"))?;
            let mut rows = stmt.query(params![self.project, now, MODEL, history])?;
            while let Some(r) = rows.next()? {
                let content: String = r.get(1)?;
                if sensitive(&content) || content.trim().is_empty() {
                    report.skipped += 1;
                    continue;
                }
                let text = content.chars().take(640).collect::<String>();
                let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
                if r.get::<_, Option<String>>(2)?.as_ref() == Some(&digest) {
                    report.reused += 1;
                    continue;
                }
                pending.push((r.get::<_, i64>(0)?, text, digest));
            }
        }
        let port = crate::models::Settings::read(&self.db)?.embedding;
        let agent = client(90);
        progress(0, pending.len());
        for chunk in pending.chunks(8) {
            let texts = chunk.iter().map(|(_, s, _)| s.as_str()).collect::<Vec<_>>();
            let vectors = encode(&agent, port, &texts)?;
            let tx = self.db.transaction()?;
            for ((id, _, digest), vector) in chunk.iter().zip(vectors) {
                tx.execute("INSERT OR REPLACE INTO embedding(memory_id,model,digest,vector) VALUES(?,?,?,?)",params![id,MODEL,digest,vector.bytes()])?;
                report.indexed += 1;
            }
            tx.commit()?;
            progress(report.indexed, pending.len());
        }
        Ok(report)
    }
}
pub fn scores(
    db: &Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> Result<HashMap<i64, f32>> {
    // Start with the optional index so an empty index never triggers a
    // support check for every message. Release the cursor during inference.
    let filter = format!(
        "{SCOPED} SELECT s.id,e.vector FROM embedding e CROSS JOIN scoped s ON s.id=e.memory_id
         WHERE e.model=?3 AND (s.state='active' OR ?4)
           AND (s.status='active' OR (?4 AND s.status='pending'))"
    );
    let mut stmt = db.prepare(&filter)?;
    let args = params![project, now, MODEL, mixed];
    if sensitive(task) || !stmt.exists(args)? {
        return Ok(HashMap::new());
    }
    let prompt = format!(
        "Instruct: Given a task, retrieve relevant coding project memories and decisions.\nQuery: {}",
        task.chars().take(1024).collect::<String>()
    );
    let q = encode(
        &client(3),
        crate::models::Settings::read(db)?.embedding,
        &[&prompt],
    )?
    .remove(0);
    // A history index can contain many thousands of 4 KiB vectors. Borrow
    // one row at a time and keep only the scores.
    let mut scores = HashMap::new();
    let mut rows = stmt.query(args)?;
    while let Some(row) = rows.next()? {
        if let Some(score) = q.similarity(row.get_ref(1)?.as_blob()?) {
            scores.insert(row.get(0)?, score);
        }
    }
    Ok(scores)
}
