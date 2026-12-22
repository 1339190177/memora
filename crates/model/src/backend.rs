//! Identify the embedding runtime behind a loopback OpenAI-compatible port.
//! The requested model alias is not a backend discriminator: comparison servers
//! reuse `Qwen3-Embedding-0.6B-Q8_0`.
use crate::client::{Client, loopback};
use anyhow::Result;
use serde::Deserialize;
use std::{
    fs::File,
    io::{BufReader, Read},
};

/// Token stored for indexes produced by the managed llama.cpp GGUF path.
pub const LEGACY_LLAMA_BACKEND: &str = "llama.cpp";
/// llama.cpp whose weight file cannot be fingerprinted on this host.
pub const UNVERIFIED_LLAMA_BACKEND: &str = "llama.cpp:unverified";
/// ONNX Runtime (or a server that identifies itself as such).
pub const ONNX_BACKEND: &str = "onnxruntime";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendIdentity {
    /// Stable token persisted with vectors. Never the model alias.
    pub token: String,
}

impl BackendIdentity {
    pub fn managed_llama() -> Self {
        Self {
            token: LEGACY_LLAMA_BACKEND.into(),
        }
    }

    pub fn is_llama_cpp(&self) -> bool {
        self.token == LEGACY_LLAMA_BACKEND || self.token == UNVERIFIED_LLAMA_BACKEND
    }

    /// Kind used to decide whether two endpoints may share a vector space.
    /// Weight verification affects the namespace hash, not this comparison.
    pub fn kind(&self) -> &str {
        if self.token == UNVERIFIED_LLAMA_BACKEND {
            LEGACY_LLAMA_BACKEND
        } else {
            &self.token
        }
    }
}

/// Backend plus the weight identity used to bind a vector namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddingSpace {
    pub backend: BackendIdentity,
    pub weights: [u8; 32],
    /// True only for llama.cpp with a content fingerprint of the GGUF weights.
    /// Those indexes keep the historical namespace hash.
    pub legacy_llama: bool,
}

impl EmbeddingSpace {
    pub fn managed_llama(weights: [u8; 32]) -> Self {
        Self {
            backend: BackendIdentity::managed_llama(),
            weights,
            legacy_llama: true,
        }
    }

    pub fn namespace_backend(&self) -> &str {
        if self.legacy_llama {
            LEGACY_LLAMA_BACKEND
        } else if self.backend.token == UNVERIFIED_LLAMA_BACKEND || self.backend.is_llama_cpp() {
            UNVERIFIED_LLAMA_BACKEND
        } else {
            self.backend.kind()
        }
    }
}

#[derive(Deserialize, Default)]
struct CatalogBody {
    #[serde(default)]
    data: Vec<CatalogModel>,
}

#[derive(Deserialize, Default)]
struct CatalogModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    owned_by: String,
}

#[derive(Deserialize, Default)]
struct Props {
    #[serde(default)]
    model_path: String,
    #[serde(default)]
    model_alias: String,
    #[serde(default)]
    build_info: String,
    #[serde(default)]
    total_slots: Option<u64>,
}

/// Probe a loopback embedding port. Does not use the model alias as identity.
/// File fingerprinting is reserved for [`resolve_embedding_space`].
pub fn identify_backend(client: &Client, port: u16) -> Result<BackendIdentity> {
    Ok(inspect(client, port)?.identity)
}

/// True when two tokens name the same runtime family.
pub fn same_backend(stored: &str, live: &str) -> bool {
    kind_of(stored) == kind_of(live)
}

fn kind_of(token: &str) -> &str {
    if token == UNVERIFIED_LLAMA_BACKEND {
        LEGACY_LLAMA_BACKEND
    } else {
        token
    }
}

/// Resolve backend and weight identity for namespace binding.
///
/// Managed llama.cpp callers should pass the GGUF fingerprint through
/// [`EmbeddingSpace::managed_llama`] instead of probing.
pub fn resolve_embedding_space(client: &Client, port: u16) -> Result<EmbeddingSpace> {
    let probe = inspect(client, port)?;
    if probe.identity.is_llama_cpp() {
        if let Some(weights) = probe.model_path.as_deref().and_then(fingerprint_file) {
            return Ok(EmbeddingSpace::managed_llama(weights));
        }
        return Ok(EmbeddingSpace {
            backend: BackendIdentity {
                token: UNVERIFIED_LLAMA_BACKEND.into(),
            },
            weights: unverified_weights(UNVERIFIED_LLAMA_BACKEND),
            legacy_llama: false,
        });
    }
    Ok(EmbeddingSpace {
        weights: unverified_weights(probe.identity.kind()),
        legacy_llama: false,
        backend: probe.identity,
    })
}

struct Probe {
    identity: BackendIdentity,
    model_path: Option<String>,
}

fn inspect(client: &Client, port: u16) -> Result<Probe> {
    let catalog = client
        .get_json_optional::<CatalogBody>(&loopback(port, "/v1/models"))?
        .unwrap_or_default();
    let props = client.get_json_optional::<Props>(&loopback(port, "/props"))?;
    let owned = catalog
        .data
        .iter()
        .map(|model| model.owned_by.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let ids = catalog
        .data
        .iter()
        .map(|model| model.id.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let llama = props.as_ref().is_some_and(looks_like_llama_props)
        || owned
            .iter()
            .any(|owner| owner.contains("llamacpp") || owner.contains("llama.cpp"));
    let onnx = owned.iter().any(|owner| owner.contains("onnx"))
        || ids.iter().any(|id| id.contains("onnx"))
        || props.as_ref().is_some_and(|props| {
            format!(
                "{} {} {}",
                props.model_path, props.model_alias, props.build_info
            )
            .to_ascii_lowercase()
            .contains("onnx")
        });
    let model_path = props
        .as_ref()
        .map(|props| props.model_path.clone())
        .filter(|path| !path.is_empty());
    let identity = if llama && !onnx {
        BackendIdentity::managed_llama()
    } else if onnx {
        BackendIdentity {
            token: ONNX_BACKEND.into(),
        }
    } else {
        BackendIdentity {
            token: unknown_token(&catalog, props.as_ref()),
        }
    };
    Ok(Probe {
        identity,
        model_path,
    })
}

fn looks_like_llama_props(props: &Props) -> bool {
    !props.model_path.is_empty()
        || !props.build_info.is_empty()
        || props.total_slots.is_some()
        || !props.model_alias.is_empty()
}

fn unknown_token(catalog: &CatalogBody, props: Option<&Props>) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-external-embedding-v1:");
    for model in &catalog.data {
        hash.update(model.owned_by.as_bytes());
        hash.update(&[0]);
        hash.update(model.id.as_bytes());
        hash.update(&[0]);
    }
    if let Some(props) = props {
        hash.update(props.build_info.as_bytes());
        hash.update(&[0]);
        hash.update(props.model_alias.as_bytes());
    }
    format!("external:{}", hash.finalize().to_hex())
}

fn unverified_weights(token: &str) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-unverified-embedding-weights-v1:");
    hash.update(token.as_bytes());
    *hash.finalize().as_bytes()
}

fn fingerprint_file(path: &str) -> Option<[u8; 32]> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut hash = blake3::Hasher::new();
    let mut buf = [0; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Some(*hash.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::client;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    fn read_request(stream: &mut impl Read) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf)
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_string()
    }

    fn serve(handler: impl Fn(&str) -> (u16, String) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming().take(16) {
                let mut stream = stream.unwrap();
                let path = read_request(&mut stream);
                let (status, payload) = handler(&path);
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
    fn alias_is_not_the_backend_discriminator() {
        let llama = serve(|path| {
            match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#.into(),
            ),
            "/props" => (
                200,
                r#"{"model_path":"/missing.gguf","model_alias":"Qwen3-Embedding-0.6B-Q8_0","build_info":"b1","total_slots":1}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        }
        });
        let onnx = serve(|path| match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"onnxruntime"}]}"#.into(),
            ),
            _ => (404, "{}".into()),
        });
        let unknown = serve(|path| match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"comparison"}]}"#.into(),
            ),
            _ => (404, "{}".into()),
        });
        let client = client(2);
        let llama_id = identify_backend(&client, llama).unwrap();
        let onnx_id = identify_backend(&client, onnx).unwrap();
        let unknown_id = identify_backend(&client, unknown).unwrap();
        assert_eq!(llama_id.token, LEGACY_LLAMA_BACKEND);
        assert_eq!(onnx_id.token, ONNX_BACKEND);
        assert!(unknown_id.token.starts_with("external:"));
        assert_ne!(llama_id.token, onnx_id.token);
        assert_ne!(onnx_id.token, unknown_id.token);
        assert_ne!(llama_id.token, unknown_id.token);
        let llama_space = resolve_embedding_space(&client, llama).unwrap();
        assert!(!llama_space.legacy_llama);
        assert_eq!(llama_space.namespace_backend(), UNVERIFIED_LLAMA_BACKEND);
        let onnx_space = resolve_embedding_space(&client, onnx).unwrap();
        assert_eq!(onnx_space.backend.token, ONNX_BACKEND);
        assert!(!onnx_space.legacy_llama);
    }

    #[test]
    fn readable_llama_weights_keep_the_legacy_backend_token() {
        let dir = tempfile_path();
        let model = dir.join("model.gguf");
        std::fs::write(&model, b"gguf-bytes").unwrap();
        let path = model.to_str().unwrap().to_string();
        let port = serve(move |req| match req {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#.into(),
            ),
            "/props" => (
                200,
                format!(
                    r#"{{"model_path":"{path}","model_alias":"Qwen3-Embedding-0.6B-Q8_0","build_info":"b1","total_slots":1}}"#
                ),
            ),
            _ => (404, "{}".into()),
        });
        let space = resolve_embedding_space(&client(2), port).unwrap();
        assert_eq!(space.backend.token, LEGACY_LLAMA_BACKEND);
        assert!(space.legacy_llama);
        assert_eq!(space.weights, *blake3::hash(b"gguf-bytes").as_bytes());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempfile_path() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "memora-backend-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
