//! Local llama-server client foundation. Domain crates depend on these traits,
//! normalized embeddings and loopback settings, not on `ureq`. HTTP stays inside this crate.

mod backend;
mod chat;
mod client;
mod defaults;
mod embed;
mod rerank;
mod settings;
mod unit;

pub use backend::{
    BackendIdentity, EmbeddingSpace, LEGACY_LLAMA_BACKEND, ONNX_BACKEND, UNVERIFIED_LLAMA_BACKEND,
    identify_backend, resolve_embedding_space, same_backend,
};
pub use chat::{Chat, ChatMessage, LlamaChat, catalog};
pub use client::{Client, client, client_with_timeout};
pub use defaults::{
    DEFAULT_CHAT_PORT, DEFAULT_EMBEDDING_PORT, DEFAULT_LAYA_PORT, DEFAULT_RERANK_PORT, LOOPBACK,
    loopback_url,
};
pub use embed::{EMBEDDING_MODEL, Embed, LlamaEmbed, retryable_rejection, unreachable_endpoint};
pub use rerank::{LlamaRerank, RERANK_MODEL, RERANK_PORT, Rerank};
pub use settings::{Settings, chat_key};
pub use unit::{DIM, MODEL, Unit, encode, encode_measured};

use anyhow::Result;

/// Catalog lookup shared by chat, embedding, and rerank servers.
pub trait Catalog {
    fn model_id(&self, requested: &str) -> Result<String>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn read_request(stream: &mut impl Read) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..header_end]);
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap_or(0))
                        })
                    })
                    .unwrap_or(0);
                if buf.len() >= header_end + 4 + length {
                    break;
                }
            }
        }
        let request = String::from_utf8_lossy(&buf);
        let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (path, body)
    }

    fn serve(handler: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming().take(8) {
                let mut stream = stream.unwrap();
                let (path, body) = read_request(&mut stream);
                let (status, payload) = handler(&path, &body);
                let reason = if status == 200 { "OK" } else { "ERR" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        port
    }

    #[test]
    fn catalog_embedding_and_rerank_round_trip() {
        let port = serve(|path, body| match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0"}]}"#.into(),
            ),
            "/v1/embeddings" => {
                if !body.contains("Qwen3-Embedding-0.6B-Q8_0") {
                    return (400, "{}".into());
                }
                (
                    200,
                    r#"{"model":"Qwen3-Embedding-0.6B-Q8_0","data":[{"index":0,"embedding":[1.0,0.0]}]}"#
                        .into(),
                )
            }
            "/v1/rerank" => (
                200,
                r#"{"model":"bge-reranker-v2-m3","results":[{"index":0,"relevance_score":1.5}]}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        });
        let client = client(2);
        assert_eq!(
            catalog(&client, port, None, EMBEDDING_MODEL).unwrap(),
            EMBEDDING_MODEL
        );
        let vectors =
            Embed::embed(&LlamaEmbed::new(client.clone(), port), &["human review"]).unwrap();
        assert_eq!(vectors, vec![vec![1.0, 0.0]]);
        let scores =
            Rerank::rerank(&LlamaRerank::new(client, port), "review", &["keep".into()]).unwrap();
        assert_eq!(scores, vec![1.5]);
    }

    #[test]
    fn chat_complete_requires_a_finished_choice() {
        let port = serve(|path, _| match path {
            "/v1/models" => (200, r#"{"data":[{"id":"fixture"}]}"#.into()),
            "/v1/chat/completions" => (
                200,
                r#"{"choices":[{"finish_reason":"stop","message":{"content":"ok"}}]}"#.into(),
            ),
            _ => (404, "{}".into()),
        });
        let chat = LlamaChat::connect(client(2), port, None, "fixture").unwrap();
        let reply = chat
            .complete(
                &[ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                }],
                16,
            )
            .unwrap();
        assert_eq!(reply, "ok");
        assert_eq!(chat.model_id("fixture").unwrap(), "fixture");
    }
}
