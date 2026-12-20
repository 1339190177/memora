//! Optional loopback embeddings. Only enabled catalog metadata is cached.
use memora_model::{Unit, client, encode};
use rmcp::model::Tool;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(super) struct Hybrid {
    pub rrf: bool,
    port: u16,
    client: memora_model::Client,
    documents: Vec<(String, String)>,
    vectors: OnceLock<Option<Vec<Unit>>>,
}

impl Hybrid {
    pub fn new(port: u16, tools: &[Tool], rrf: bool) -> Self {
        let documents = tools
            .iter()
            .filter(|t| super::search::rankable_read(&t.name))
            .map(|tool| {
                let text = format!(
                    "{} {} {} {}",
                    tool.name,
                    tool.description.as_deref().unwrap_or_default(),
                    super::reads::detail(&tool.name).map_or("", |info| info.fields),
                    super::examples::task(&tool.name)
                );
                (tool.name.to_string(), text)
            })
            .collect();
        Self {
            rrf,
            port,
            client: client(2),
            documents,
            vectors: OnceLock::new(),
        }
    }

    pub fn scores(&self, query: &str) -> Option<HashMap<&str, f64>> {
        // A failed catalog request disables semantic ranking for this connection.
        // Avoid repeated timeouts when no local embedding server is listening.
        let vectors = self
            .vectors
            .get_or_init(|| {
                let docs = self
                    .documents
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<Vec<_>>();
                encode(&self.client, self.port, &docs).ok()
            })
            .as_ref()?;
        let query = encode(&self.client, self.port, &[query])
            .ok()?
            .pop()?
            .bytes();
        self.documents
            .iter()
            .zip(vectors)
            .map(|((name, _), vector)| Some((name.as_str(), f64::from(vector.similarity(&query)?))))
            .collect()
    }
}
