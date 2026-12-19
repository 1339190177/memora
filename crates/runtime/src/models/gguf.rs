//! Recognize a renamed embedding weight (e.g. qwen.gguf). Parse only the
//! bounded, little-endian v3 metadata. llama.cpp still validates the tensors.
//! https://github.com/ggml-org/ggml/blob/master/docs/gguf.md
use std::{fs::File, io::Read, path::Path};

pub(crate) fn qwen_embedding(path: &Path) -> std::io::Result<bool> {
    // Quantization can follow the tokenizer tables (about 6 MiB for Qwen3).
    let mut bytes = Vec::new();
    File::open(path)?
        .take(8 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    Ok(matches_model(&bytes).unwrap_or(false))
}

fn take<'a>(data: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (bytes, rest) = data.split_at_checked(size)?;
    *data = rest;
    Some(bytes)
}

fn number(data: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(take(data, 4)?.try_into().ok()?))
}

fn count(data: &mut &[u8]) -> Option<usize> {
    u64::from_le_bytes(take(data, 8)?.try_into().ok()?)
        .try_into()
        .ok()
}

fn string<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let size = count(data)?;
    take(data, size)
}

fn skip(data: &mut &[u8], kind: u32) -> Option<()> {
    let (kind, n) = if kind == 9 {
        (number(data)?, count(data)?)
    } else {
        (kind, 1)
    };
    if kind == 8 {
        for _ in 0..n {
            string(data)?;
        }
    } else {
        let width = match kind {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            _ => return None,
        };
        take(data, n.checked_mul(width)?)?;
    }
    Some(())
}

fn matches_model(mut data: &[u8]) -> Option<bool> {
    if take(&mut data, 4)? != b"GGUF" || number(&mut data)? != 3 || count(&mut data)? == 0 {
        return None;
    }
    let (mut embedding, mut size, mut dimensions, mut q8) = (false, false, false, false);
    for _ in 0..count(&mut data)? {
        match (string(&mut data)?, number(&mut data)?) {
            (b"general.basename", 8) => {
                embedding = string(&mut data)?.eq_ignore_ascii_case(b"qwen3-embedding")
            }
            (b"general.size_label", 8) => size = string(&mut data)?.eq_ignore_ascii_case(b"0.6B"),
            (b"qwen3.embedding_length", 4) => {
                dimensions = number(&mut data)? as usize == memora_memory::embedding::DIM
            }
            (b"general.file_type", 4) => q8 = number(&mut data)? == 7,
            (_, kind) => skip(&mut data, kind)?,
        }
    }
    Some(embedding && size && dimensions && q8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_model_needs_matching_metadata_after_the_tokenizer() {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(5u64.to_le_bytes());
        let put = |out: &mut Vec<u8>, value: &str| {
            out.extend((value.len() as u64).to_le_bytes());
            out.extend(value.as_bytes());
        };
        for (field, value) in [
            ("general.basename", "qwen3-embedding"),
            ("general.size_label", "0.6B"),
        ] {
            put(&mut bytes, field);
            bytes.extend(8u32.to_le_bytes());
            put(&mut bytes, value);
        }
        put(&mut bytes, "tokenizer.ggml.tokens");
        bytes.extend(9u32.to_le_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        put(&mut bytes, "one");
        for (field, value) in [
            ("qwen3.embedding_length", 1024u32),
            ("general.file_type", 7),
        ] {
            put(&mut bytes, field);
            bytes.extend(4u32.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        assert_eq!(matches_model(&bytes), Some(true));
        for end in 0..bytes.len() {
            assert_ne!(matches_model(&bytes[..end]), Some(true));
        }
        let end = bytes.len();
        bytes[end - 4] = 1;
        assert_eq!(matches_model(&bytes), Some(false));
        bytes[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(matches_model(&bytes), None);
    }
}
