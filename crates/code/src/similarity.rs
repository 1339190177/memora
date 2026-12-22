//! Bounded MinHash and locality-sensitive hashing for function bodies.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::OnceLock,
};
use tree_sitter::Node;

const BANDS: usize = 16;
const ROWS: usize = 4;
const MAX_BODY_BYTES: usize = 16 * 1024;
const MIN_SHINGLES: usize = 8;
const MAX_BUCKET_MEMBERS: usize = 64;
const MAX_CANDIDATES: usize = 200_000;
const SIMILARITY_THRESHOLD: f64 = 0.82;

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Sketch([[u64; ROWS]; BANDS]);

impl Sketch {
    pub(crate) fn encode(&self) -> Vec<u8> {
        self.0
            .iter()
            .flatten()
            .flat_map(|row| row.to_le_bytes())
            .collect()
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BANDS * ROWS * 8 {
            return None;
        }
        let mut bands = [[0; ROWS]; BANDS];
        for (row, &bytes) in bands.iter_mut().flatten().zip(bytes.as_chunks::<8>().0) {
            *row = u64::from_le_bytes(bytes);
        }
        Some(Self(bands))
    }
}

fn token_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte.to_ascii_lowercase())).wrapping_mul(0x100000001b3)
    })
}

fn mix(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

fn coefficients() -> &'static [[(u64, u64); ROWS]; BANDS] {
    static COEFFICIENTS: OnceLock<[[(u64, u64); ROWS]; BANDS]> = OnceLock::new();
    COEFFICIENTS.get_or_init(|| {
        let mut state = 0_u64;
        let mut next = || {
            state = state.wrapping_add(0x9e3779b97f4a7c15);
            mix(state)
        };
        std::array::from_fn(|_| std::array::from_fn(|_| (next() | 1, next())))
    })
}

fn literal(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "raw_string_literal"
            | "interpreted_string_literal"
            | "multiline_string_literal"
            | "line_string_literal"
            | "template_string"
            | "text_block"
            | "concatenated_string"
            | "char_literal"
            | "character_literal"
            | "rune_literal"
    )
}

pub(crate) fn sketch(node: Node<'_>, source: &str) -> Option<Sketch> {
    let owner = if node.kind() == "variable_declarator" {
        node.child_by_field_name("value")?
    } else {
        node
    };
    let body = owner.child_by_field_name("body").or_else(|| {
        let mut cursor = owner.walk();
        owner
            .named_children(&mut cursor)
            .find(|child| child.kind() == "function_body")
    })?;
    if body.byte_range().len() > MAX_BODY_BYTES {
        return None;
    }

    let mut shingles = HashSet::new();
    let mut tokens = [0_u64; 3];
    let mut length = 0;
    let mut cursor = body.walk();
    'visit: loop {
        let node = cursor.node();
        let kind = node.kind();
        if !kind.ends_with("comment") {
            let token = if node.is_named() && literal(kind) {
                b"<literal>".as_slice()
            } else if cursor.goto_first_child() {
                continue;
            } else {
                let bytes = &source.as_bytes()[node.byte_range()];
                if bytes.first().is_some_and(u8::is_ascii_digit) {
                    b"<number>"
                } else {
                    bytes
                }
            };
            if !token.is_empty() {
                tokens.rotate_left(1);
                tokens[2] = token_hash(token);
                length += 1;
                if length >= tokens.len() {
                    shingles
                        .insert(tokens[0].rotate_left(11) ^ tokens[1].rotate_left(29) ^ tokens[2]);
                }
            }
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'visit;
            }
        }
    }
    if shingles.len() < MIN_SHINGLES {
        return None;
    }
    let mut bands = [[u64::MAX; ROWS]; BANDS];
    for shingle in shingles {
        for (row, &(multiplier, offset)) in bands
            .iter_mut()
            .flatten()
            .zip(coefficients().iter().flatten())
        {
            *row = (*row).min(multiplier.wrapping_mul(shingle).wrapping_add(offset));
        }
    }
    Some(Sketch(bands))
}

pub(crate) fn pairs(
    sketches: &[Sketch],
) -> (usize, impl Iterator<Item = (usize, usize, f64)> + '_) {
    let candidates = candidate_pairs(sketches);
    (
        candidates.len(),
        candidates.into_iter().filter_map(move |(left, right)| {
            score(&sketches[left], &sketches[right]).map(|score| (left, right, score))
        }),
    )
}

fn candidate_pairs(sketches: &[Sketch]) -> BTreeSet<(usize, usize)> {
    let mut candidates = BTreeSet::new();
    'bands: for band in 0..BANDS {
        let mut buckets: BTreeMap<[u64; ROWS], Vec<usize>> = BTreeMap::new();
        for (index, sketch) in sketches.iter().enumerate() {
            let members = buckets.entry(sketch.0[band]).or_default();
            if members.len() <= MAX_BUCKET_MEMBERS {
                members.push(index);
            }
        }
        for members in buckets
            .values()
            .filter(|members| members.len() <= MAX_BUCKET_MEMBERS)
        {
            for (index, &left) in members.iter().enumerate() {
                for &right in &members[index + 1..] {
                    candidates.insert((left, right));
                    if candidates.len() == MAX_CANDIDATES {
                        break 'bands;
                    }
                }
            }
        }
    }
    candidates
}

fn score(left: &Sketch, right: &Sketch) -> Option<f64> {
    let equal = left
        .0
        .iter()
        .flatten()
        .zip(right.0.iter().flatten())
        .filter(|(left, right)| left == right)
        .count();
    let score = equal as f64 / (BANDS * ROWS) as f64;
    (score >= SIMILARITY_THRESHOLD).then_some((score * 100.0).round() / 100.0)
}

mod incremental;
pub(crate) mod index;
pub(crate) use incremental::near_delta;
