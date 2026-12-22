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

/// True when the embedding server is unreachable or the socket is dead.
/// Read timeouts, HTTP rejections, and response decode or schema errors stay
/// off this path so a live server is not quarantined.
pub fn unreachable_endpoint(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        if let Some(error) = cause.downcast_ref::<ureq::Error>() {
            return match error {
                ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => true,
                ureq::Error::Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve) => true,
                ureq::Error::Io(io) => dead_socket(io.kind()),
                _ => false,
            };
        }
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| dead_socket(io.kind()))
    })
}

fn dead_socket(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::NotConnected
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::AddrNotAvailable
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::client_with_timeout;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    fn read_http_request(stream: &mut impl Read) {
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
    }

    #[test]
    fn classifies_timeouts_decode_errors_and_dead_sockets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
            thread::sleep(Duration::from_millis(80));
        });
        let timeout = LlamaEmbed::new(client_with_timeout(Duration::from_millis(20)), port)
            .measured(&["abc"])
            .unwrap_err();
        assert!(!unreachable_endpoint(&timeout), "{timeout}");
        assert!(!retryable_rejection(&timeout), "{timeout}");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
            let body = "not-json";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        let decode = LlamaEmbed::new(client_with_timeout(Duration::from_secs(1)), port)
            .measured(&["abc"])
            .unwrap_err();
        assert!(!unreachable_endpoint(&decode), "{decode}");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_http_request(&mut stream);
        });
        let disconnected = LlamaEmbed::new(client_with_timeout(Duration::from_secs(1)), port)
            .measured(&["abc"])
            .unwrap_err();
        assert!(unreachable_endpoint(&disconnected), "{disconnected}");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let refused = LlamaEmbed::new(client_with_timeout(Duration::from_secs(1)), port)
            .measured(&["abc"])
            .unwrap_err();
        assert!(unreachable_endpoint(&refused), "{refused}");
    }
}
