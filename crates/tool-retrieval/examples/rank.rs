//! Offline JSONL adapter. Only documents and query strings enter this process.
//! The caller maps row numbers back to external IDs and computes metrics.
use std::io::{self, BufRead};
use tool_retrieval::{Document, Index};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = io::stdin().lock().lines();
    let count = lines
        .next()
        .ok_or("expected document count")??
        .parse::<usize>()?;
    let mut docs = Vec::with_capacity(count);
    for line in lines.by_ref().take(count) {
        let [name, description, inputs, outputs]: [String; 4] = serde_json::from_str(&line?)?;
        docs.push(Document {
            name,
            description,
            inputs,
            outputs,
            ..Default::default()
        });
    }
    let index = Index::new(&docs);
    for line in lines {
        let query: String = serde_json::from_str(&line?)?;
        let ids: Vec<_> = index.bm25(&query).into_iter().map(|(id, _)| id).collect();
        println!("{}", serde_json::to_string(&ids)?);
    }
    Ok(())
}
