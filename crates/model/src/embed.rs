use crate::client::{Client, loopback};
use anyhow::{Result, ensure};
use serde::Deserialize;

pub const EMBEDDING_MODEL: &str = "Qwen3-Embedding-0.6B-Q8_0";

/// Encode texts into dense vectors. Domain crates keep normalization and storage.
pub trait Embed {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
}

pub struct LlamaEmbed {
    client: Client,
    port: u16,
    model: String,
}

impl LlamaEmbed {
    pub fn new(client: Client, port: u16) -> Self {
        Self {
            client,
            port,
            model: EMBEDDING_MODEL.into(),
        }
    }
}

#[derive(Deserialize)]
struct Row {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct Response {
    model: String,
    data: Vec<Row>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: Option<usize>,
}

impl Embed for LlamaEmbed {
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(self.measured(texts)?.0)
    }
}

impl LlamaEmbed {
    pub(crate) fn measured(&self, texts: &[&str]) -> Result<(Vec<Vec<f32>>, Option<usize>)> {
        let mut response: Response = self.client.post_json(
            &loopback(self.port, "/v1/embeddings"),
            serde_json::json!({"model": self.model, "input": texts}),
        )?;
        ensure!(
            response.model == self.model && response.data.len() == texts.len(),
            "unexpected embedding response"
        );
        response.data.sort_by_key(|row| row.index);
        let rows = response
            .data
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                ensure!(i == row.index, "invalid response order");
                Ok(row.embedding)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((
            rows,
            response
                .usage
                .and_then(|v| v.prompt_tokens)
                .filter(|&n| n > 0),
        ))
    }
}

/// A transient HTTP rejection is terminal for that request. With transport
/// errors we cannot assume the server stopped executing the previous batch.
pub fn retryable_rejection(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<ureq::Error>(),
        Some(ureq::Error::StatusCode(429 | 500 | 502 | 503))
    )
}
