//! Lazy connection-local embeddings of public fields. No queries are cached.
use memora_model::{Unit, client, encode};
use std::sync::OnceLock;
use tool_retrieval::Document;

pub(super) struct Hybrid {
    port: u16,
    client: memora_model::Client,
    passages: Vec<(usize, String)>,
    size: usize,
    vectors: OnceLock<Option<Vec<Unit>>>,
}

impl Hybrid {
    pub fn new(port: u16, docs: &[Document]) -> Self {
        let passages = docs
            .iter()
            .enumerate()
            .flat_map(|(id, doc)| doc.passages().into_iter().map(move |text| (id, text)))
            .collect();
        Self {
            port,
            client: client(2),
            passages,
            size: docs.len(),
            vectors: OnceLock::new(),
        }
    }

    pub fn scores(&self, query: &str) -> Option<Vec<f64>> {
        let vectors = self
            .vectors
            .get_or_init(|| {
                let mut vectors = Vec::new();
                for batch in self.passages.chunks(16) {
                    let texts: Vec<_> = batch.iter().map(|(_, s)| s.as_str()).collect();
                    vectors.extend(encode(&self.client, self.port, &texts).ok()?);
                }
                Some(vectors)
            })
            .as_ref()?;
        let instruction = format!(
            "Instruct: Retrieve tools that can perform the requested task.\nQuery: {query}"
        );
        let query = encode(&self.client, self.port, &[&instruction])
            .ok()?
            .pop()?
            .bytes();
        let mut scores = vec![-1.0_f64; self.size];
        for ((id, _), vector) in self.passages.iter().zip(vectors) {
            scores[*id] = scores[*id].max(f64::from(vector.similarity(&query)?));
        }
        Some(scores)
    }
}
