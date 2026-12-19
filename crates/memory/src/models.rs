//! Loopback services shared by the workbench, native chat and retrieval.
use anyhow::Result;

pub use memora_model::Settings;

// Never send the host's credential to a port chosen by a browser or database.
pub(crate) fn key(port: u16) -> Result<Option<String>> {
    memora_model::chat_key(port)
}

pub fn catalog(port: u16, key: Option<&str>, requested: &str) -> Result<String> {
    memora_model::catalog(&crate::embedding::client(2), port, key, requested)
}

pub fn status(settings: &Settings) -> serde_json::Value {
    use serde_json::json;
    fn describe(result: Result<String>) -> serde_json::Value {
        match result {
            Ok(id) => json!({"model":id}),
            Err(err) => json!({"error":err.to_string()}),
        }
    }
    std::thread::scope(|scope| {
        let embedding = scope.spawn(|| catalog(settings.embedding, None, crate::embedding::MODEL));
        let chat = key(settings.chat)
            .and_then(|key| catalog(settings.chat, key.as_deref(), &settings.model));
        json!({"settings":settings,"chat":describe(chat),"embedding":describe(embedding.join().unwrap())})
    })
}
