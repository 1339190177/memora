use crate::client::{Client, loopback};
use anyhow::{Result, ensure};
use serde::Deserialize;

pub const RERANK_MODEL: &str = "bge-reranker-v2-m3";
pub const RERANK_PORT: u16 = crate::DEFAULT_RERANK_PORT;

/// Score a query against candidate documents. Scores are model logits.
pub trait Rerank {
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>>;
}

pub struct LlamaRerank {
    client: Client,
    port: u16,
    model: String,
}

impl LlamaRerank {
    pub fn new(client: Client, port: u16) -> Self {
        Self {
            client,
            port,
            model: RERANK_MODEL.into(),
        }
    }
}

#[derive(Deserialize)]
struct Response {
    model: String,
    results: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    index: usize,
    relevance_score: f32,
}

impl Response {
    fn ordered(self, n: usize, model: &str) -> Result<Vec<f32>> {
        ensure!(
            self.model == model && self.results.len() == n,
            "invalid rerank response"
        );
        let mut rows = self.results;
        rows.sort_by_key(|row| row.index);
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                ensure!(
                    i == row.index && row.relevance_score.is_finite(),
                    "invalid rerank score"
                );
                Ok(row.relevance_score)
            })
            .collect()
    }
}

impl Rerank for LlamaRerank {
    fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>> {
        let mut scores = Vec::with_capacity(documents.len());
        for batch in documents.chunks(8) {
            let response: Response = self.client.post_json(
                &loopback(self.port, "/v1/rerank"),
                serde_json::json!({"model": self.model, "query": query, "documents": batch}),
            )?;
            scores.extend(response.ordered(batch.len(), &self.model)?);
        }
        Ok(scores)
    }
}
