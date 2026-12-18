//! Sparse positional postings over the redacted chunk bytes of a Git blob.
//! Sample every sixth byte. Any eight-byte substring contains a complete
//! sampled trigram, so probing all six alignments cannot miss such a match.
//! The upper 24 bits hold the three case-folded bytes. The remaining bits
//! hold a local chunk ordinal and a byte offset. No worktree IDs are stored.
use crate::tree::ParsedFile;
use std::collections::BTreeMap;

const STRIDE: usize = 6;

fn prefix(bytes: &[u8]) -> u64 {
    let mut v = [0; 8];
    for (x, b) in v.iter_mut().zip(bytes.iter().take(3)) {
        *x = b.to_ascii_lowercase()
    }
    u64::from_be_bytes(v)
}

pub(crate) fn build(parsed: &ParsedFile) -> Vec<u8> {
    let mut postings = Vec::new();
    for (ordinal, c) in parsed.symbols.iter().flat_map(|s| &s.chunks).enumerate() {
        // Files are bounded to 1 MiB and chunks to 1,100 characters.
        for (pos, bytes) in c.body.as_bytes().windows(3).enumerate().step_by(STRIDE) {
            postings.push(prefix(bytes) | ((ordinal as u64) << 16) | pos as u64);
        }
    }
    postings.sort_unstable();
    postings.into_iter().flat_map(u64::to_be_bytes).collect()
}

pub(crate) fn candidates(data: &[u8], key: &[u8]) -> BTreeMap<usize, Vec<usize>> {
    let mut found = BTreeMap::<usize, Vec<usize>>::new();
    let entries = data.as_chunks::<8>().0;
    for (shift, bytes) in key.windows(3).take(STRIDE).enumerate() {
        let start = prefix(bytes).to_be_bytes();
        let offset = entries.partition_point(|x| *x < start);
        for entry in &entries[offset..] {
            if entry[..3] != start[..3] {
                break;
            }
            let value = u64::from_be_bytes(*entry);
            let pos = (value & 0xffff) as usize;
            let ordinal = ((value >> 16) & 0xffffff) as usize;
            if pos >= shift {
                found.entry(ordinal).or_default().push(pos - shift)
            }
        }
    }
    found
}

#[test]
fn all_phases_and_unicode_use_byte_positions() {
    for phase in 0..STRIDE {
        let body = format!("{}你好SpecialValue", "x".repeat(phase));
        let (symbols, imports) = crate::parse::extract(
            crate::parse::grammar(std::path::Path::new("a.rs")).unwrap(),
            &format!("fn demo() {{ let s=\"{body}\"; }}"),
        )
        .unwrap();
        let parsed = ParsedFile {
            symbols,
            imports,
            digest: String::new(),
        };
        let data = build(&parsed);
        let raw = &parsed.symbols[0].chunks[0].body;
        for text in ["你好Special", "SpecialV", "cialValu"] {
            assert!(
                candidates(&data, text.to_ascii_lowercase().as_bytes())[&0]
                    .contains(&raw.find(text).unwrap())
            );
        }
    }
}
