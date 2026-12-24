//! Identify the embedding runtime behind a loopback OpenAI-compatible port.
//! The requested model alias is not a backend discriminator: comparison servers
//! reuse `Qwen3-Embedding-0.6B-Q8_0`.
use crate::client::{Client, loopback};
use anyhow::Result;
use serde::Deserialize;
use std::{
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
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
    #[allow(dead_code)]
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
        if let Some(weights) = probe.model_path.as_deref().and_then(fingerprint_weights) {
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
    let llama = owned
        .iter()
        .any(|owner| owner.contains("llamacpp") || owner.contains("llama.cpp"))
        || props.as_ref().is_some_and(looks_like_llama_props);
    // Explicit llama.cpp markers win over path/alias/id substrings such as
    // `/models/onnx-comparison/model.gguf`. owned_by containing onnx still counts.
    let onnx = owned.iter().any(|owner| owner.contains("onnx"))
        || (!llama
            && (ids.iter().any(|id| id.contains("onnx"))
                || props.as_ref().is_some_and(|props| {
                    format!(
                        "{} {} {}",
                        props.model_path, props.model_alias, props.build_info
                    )
                    .to_ascii_lowercase()
                    .contains("onnx")
                })));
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
    // llama-server reports the loaded GGUF path. Alias, slot count, and build
    // info alone are not enough: an ONNX server can copy those fields.
    let build = props.build_info.to_ascii_lowercase();
    props.model_path.to_ascii_lowercase().ends_with(".gguf")
        || (build.starts_with('b') && build.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
}

fn unknown_token(catalog: &CatalogBody, props: Option<&Props>) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"memora-external-embedding-v1:");
    // Canonicalise catalog order before hashing so a reshuffled listing on
    // the same server does not mint a new identity. Keep original casing:
    // two external servers can advertise the same model with differently
    // cased owners and still produce incompatible embeddings, and catalog
    // text alone is not a verified weight identity.
    let mut models = catalog
        .data
        .iter()
        .map(|m| (m.owned_by.clone(), m.id.clone()))
        .collect::<Vec<_>>();
    models.sort();
    models.dedup();
    for (owned_by, id) in &models {
        hash.update(owned_by.as_bytes());
        hash.update(&[0]);
        hash.update(id.as_bytes());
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

type WeightStamp = (PathBuf, u64, std::time::SystemTime);

fn fingerprint_weights(path: &str) -> Option<[u8; 32]> {
    let parts = gguf_parts(Path::new(path))?;
    let stamps = parts
        .iter()
        .map(|part| {
            let meta = part.metadata().ok()?;
            Some((part.clone(), meta.len(), meta.modified().ok()?))
        })
        .collect::<Option<Vec<WeightStamp>>>()?;
    static CACHE: std::sync::Mutex<Option<(Vec<WeightStamp>, [u8; 32])>> =
        std::sync::Mutex::new(None);
    if let Ok(guard) = CACHE.lock()
        && let Some((cached, digest)) = guard.as_ref()
        && cached == &stamps
    {
        return Some(*digest);
    }
    let mut hash = blake3::Hasher::new();
    for part in &parts {
        if parts.len() > 1 {
            let size = part.metadata().ok()?.len();
            hash.update(&size.to_le_bytes());
        }
        let file = File::open(part).ok()?;
        let mut reader = BufReader::new(file);
        let mut buf = [0; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
    }
    let digest = *hash.finalize().as_bytes();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((stamps, digest));
    }
    Some(digest)
}

fn gguf_parts(first: &Path) -> Option<Vec<PathBuf>> {
    let split = first
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit_once("-00001-of-"));
    let mut paths = vec![first.to_owned()];
    if let Some((prefix, count)) = split {
        if count.len() != 5 || !count.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let total = count.parse::<usize>().ok()?;
        if total == 0 {
            return None;
        }
        for i in 2..=total {
            paths.push(first.with_file_name(format!("{prefix}-{i:05}-of-{count}.gguf")));
        }
    }
    if paths.iter().all(|path| path.is_file()) {
        Some(paths)
    } else {
        None
    }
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

    #[test]
    fn llama_markers_override_onnx_substrings_in_paths() {
        let llama = serve(|path| {
            match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#.into(),
            ),
            "/props" => (
                200,
                r#"{"model_path":"/models/onnx-comparison/model.gguf","model_alias":"Qwen3-Embedding-0.6B-Q8_0","build_info":"b1","total_slots":1}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        }
        });
        let id = identify_backend(&client(2), llama).unwrap();
        assert_eq!(id.token, LEGACY_LLAMA_BACKEND);
        let onnx = serve(|path| match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"onnxruntime"}]}"#.into(),
            ),
            _ => (404, "{}".into()),
        });
        assert_eq!(
            identify_backend(&client(2), onnx).unwrap().token,
            ONNX_BACKEND
        );
    }

    #[test]
    fn unknown_backend_token_is_order_stable_but_keeps_catalog_casing() {
        let ordered = serve(|path| {
            match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"embed-a","owned_by":"Provider"},{"id":"embed-b","owned_by":"Provider"}]}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        }
        });
        let reversed = serve(|path| {
            match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"embed-b","owned_by":"Provider"},{"id":"embed-a","owned_by":"Provider"}]}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        }
        });
        let lowered = serve(|path| {
            match path {
            "/v1/models" => (
                200,
                r#"{"data":[{"id":"embed-a","owned_by":"provider"},{"id":"embed-b","owned_by":"provider"}]}"#
                    .into(),
            ),
            _ => (404, "{}".into()),
        }
        });
        let client = client(2);
        let ordered_id = identify_backend(&client, ordered).unwrap();
        let reversed_id = identify_backend(&client, reversed).unwrap();
        let lowered_id = identify_backend(&client, lowered).unwrap();
        assert!(ordered_id.token.starts_with("external:"));
        assert_eq!(ordered_id.token, reversed_id.token);
        assert_ne!(ordered_id.token, lowered_id.token);
        let ordered_space = resolve_embedding_space(&client, ordered).unwrap();
        let lowered_space = resolve_embedding_space(&client, lowered).unwrap();
        assert_ne!(ordered_space.weights, lowered_space.weights);
    }

    #[test]
    fn split_gguf_fingerprint_covers_every_shard() {
        let dir = tempfile_path();
        let first = dir.join("model-00001-of-00002.gguf");
        let second = dir.join("model-00002-of-00002.gguf");
        std::fs::write(&first, b"shard-one").unwrap();
        std::fs::write(&second, b"shard-two").unwrap();
        let path = first.to_str().unwrap().to_string();
        let port = serve({
            let path = path.clone();
            move |req| match req {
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
            }
        });
        let space = resolve_embedding_space(&client(2), port).unwrap();
        let mut expected = blake3::Hasher::new();
        expected.update(&(b"shard-one".len() as u64).to_le_bytes());
        expected.update(b"shard-one");
        expected.update(&(b"shard-two".len() as u64).to_le_bytes());
        expected.update(b"shard-two");
        assert_eq!(space.weights, *expected.finalize().as_bytes());
        std::fs::write(&second, b"shard-two-changed").unwrap();
        let changed = resolve_embedding_space(&client(2), port).unwrap();
        assert_ne!(space.weights, changed.weights);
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
