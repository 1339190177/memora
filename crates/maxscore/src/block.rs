//! Fixed docid windows, with one occupancy bit per doc. This is a derived
//! in-memory view built either eagerly from one Tantivy segment or lazily
//! from persisted postings across all shards in a snapshot.
use crate::aligned::{Stats, WEIGHTS, idf, score};
use anyhow::{Result, ensure};
use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap},
    mem::size_of,
};
use tantivy::schema::IndexRecordOption;

const WIDTH: usize = u128::BITS as usize;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Scan,
    Wand,
    MaxScore,
}

#[derive(Default, Debug)]
pub struct Counts {
    pub windows: usize,
    pub skipped: usize,
    pub scored: usize,
    pub pivots: usize,
    pub nonessential: usize,
    pub fallback: bool,
}

#[derive(Default)]
struct Block {
    mask: u128,
    upper: f64,
    start: u32,
    window: u32,
}

struct List {
    idf: f64,
    blocks: Vec<Block>,
    freq: Vec<u32>,
}

impl List {
    fn build(rows: &[(i64, f64)], docs: &[u32], freq: &[u32]) -> Self {
        let weight = idf(rows.len(), docs.len());
        let mut blocks = Vec::<Block>::new();
        let mut values = Vec::with_capacity(docs.len());
        for &d in docs {
            let window = d / u128::BITS;
            if blocks.last().is_none_or(|b| b.window != window) {
                blocks.push(Block {
                    window,
                    start: values.len() as u32,
                    ..Default::default()
                });
            }
            let b = blocks.last_mut().unwrap();
            let tf = freq[d as usize];
            b.mask |= 1u128 << (d % u128::BITS);
            values.push(tf);
            // Same normalization, saturation and IDF as the final reduction.
            b.upper = b
                .upper
                .max(-score(&[weight], &[tf as f64], rows[d as usize].1));
        }
        Self {
            idf: weight,
            blocks: blocks.into_boxed_slice().into_vec(),
            freq: values,
        }
    }
}

#[derive(Default)]
pub struct Blocks {
    lists: HashMap<Vec<u8>, List>,
}

impl Blocks {
    pub fn build(stats: &Stats) -> Result<Self> {
        let mut lists = HashMap::new();
        Self::visit(stats, |key, docs, freq| {
            lists.insert(key, List::build(&stats.rows, docs, freq));
            Ok(())
        })?;
        Ok(Self { lists })
    }

    // The runtime stores raw weighted postings. IDF and upper bounds must
    // be computed over the whole current corpus, never one shard at a time.
    pub(crate) fn visit(
        stats: &Stats,
        mut emit: impl FnMut(Vec<u8>, &[u32], &[u32]) -> Result<()>,
    ) -> Result<()> {
        let mut streams = stats
            .indexes
            .iter()
            .map(|index| index.terms().stream())
            .collect::<std::io::Result<Vec<_>>>()?;
        let mut live = streams.iter_mut().map(|s| s.advance()).collect::<Vec<_>>();
        let mut freq = vec![0u32; stats.rows.len()];
        let mut docs = Vec::new();
        // Three-way dictionary merge. Each field contributes once to the
        // same doc's weighted frequency. Never build from a query sample.
        while let Some(key) = streams
            .iter()
            .zip(&live)
            .filter(|(_, ok)| **ok)
            .map(|(s, _)| s.key())
            .min()
            .map(<[u8]>::to_vec)
        {
            for (i, stream) in streams.iter_mut().enumerate() {
                if !live[i] || stream.key() != key {
                    continue;
                }
                let mut reader = stats.indexes[i].read_block_postings_from_terminfo(
                    stream.value(),
                    IndexRecordOption::WithFreqs,
                )?;
                let mut remaining = reader.doc_freq() as usize;
                while remaining > 0 {
                    let n = reader.block_len();
                    ensure!(n > 0 && n <= remaining, "invalid block");
                    for (&doc, &tf) in reader.docs()[..n].iter().zip(&reader.freqs()[..n]) {
                        let f = &mut freq[doc as usize];
                        if *f == 0 {
                            docs.push(doc);
                        }
                        *f += WEIGHTS[i] * tf;
                    }
                    remaining -= n;
                    if remaining > 0 {
                        reader.advance();
                    }
                }
                live[i] = stream.advance();
            }
            docs.sort_unstable();
            emit(key, &docs, &freq)?;
            for d in docs.drain(..) {
                freq[d as usize] = 0;
            }
        }
        Ok(())
    }

    // Iterate raw term frequencies from the previous snapshot in document
    // order. Never transfer IDF, norms or pruning bounds between corpora.
    pub(crate) fn take_postings(&mut self, term: &[u8], mut visit: impl FnMut(usize, u32)) -> bool {
        let Some(list) = self.lists.remove(term) else {
            return false;
        };
        let mut values = list.freq.into_iter();
        for block in list.blocks {
            let mut bits = block.mask;
            while bits != 0 {
                let doc = block.window as usize * WIDTH + bits.trailing_zeros() as usize;
                visit(doc, values.next().expect("one frequency per occupied bit"));
                bits &= bits - 1;
            }
        }
        true
    }

    pub(crate) fn contains(&self, term: &[u8]) -> bool {
        self.lists.contains_key(term)
    }

    pub(crate) fn insert(&mut self, term: &[u8], rows: &[(i64, f64)], docs: &[u32], freq: &[u32]) {
        if !docs.is_empty() {
            self.lists
                .insert(term.to_vec(), List::build(rows, docs, freq));
        }
    }

    // Payload only. Hash table buckets, allocator overhead and scratch excluded.
    pub fn payload_bytes(&self) -> usize {
        self.lists
            .iter()
            .map(|(key, list)| {
                key.len()
                    + size_of::<(Vec<u8>, List)>()
                    + list.blocks.len() * size_of::<Block>()
                    + list.freq.len() * size_of::<u32>()
            })
            .sum()
    }

    pub fn rank(
        &self,
        rows: &[(i64, f64)],
        terms: &[&str],
        k: usize,
        method: Method,
        counts: &mut Counts,
    ) -> Vec<(i64, f64)> {
        if k == 0 {
            return vec![];
        }
        let mut weights = vec![0.; terms.len()];
        let mut streams = Vec::new();
        for (col, term) in terms.iter().enumerate() {
            if let Some(list) = self.lists.get(term.as_bytes()) {
                weights[col] = list.idf;
                streams.push((col, list, 0usize));
            }
        }
        let mut top = Top::new(k, weights);
        let mut cursors = Vec::with_capacity(streams.len());
        while let Some(window) = streams
            .iter()
            .filter_map(|(_, l, i)| l.blocks.get(*i).map(|b| b.window))
            .min()
        {
            cursors.clear();
            for (col, list, pos) in &mut streams {
                if let Some(block) = list.blocks.get(*pos).filter(|b| b.window == window) {
                    cursors.push(Cursor {
                        col: *col,
                        block,
                        freq: &list.freq[block.start as usize..],
                        mask: block.mask,
                    });
                    *pos += 1;
                }
            }
            counts.windows += 1;
            let base = window as usize * WIDTH;
            let docs = &rows[base..rows.len().min(base + WIDTH)];
            if method != Method::Scan
                && cursors.iter().map(|c| c.block.upper).sum::<f64>() < top.cut
            {
                counts.skipped += 1;
                continue;
            }
            match method {
                Method::Wand => wand(&mut cursors, docs, &mut top, counts),
                Method::MaxScore | Method::Scan => maxscore(
                    &mut cursors,
                    docs,
                    &mut top,
                    counts,
                    method == Method::MaxScore,
                ),
            }
        }
        top.heap
            .into_sorted_vec()
            .into_iter()
            .map(|hit| (hit.id, hit.score))
            .collect()
    }
}

// Negative FTS5 scores sort ascending. The worst retained hit is at the root.
#[derive(PartialEq)]
struct Hit {
    score: f64,
    id: i64,
}
impl Eq for Hit {}
impl PartialOrd for Hit {
    fn partial_cmp(&self, rhs: &Self) -> Option<Ordering> {
        Some(self.cmp(rhs))
    }
}
impl Ord for Hit {
    fn cmp(&self, rhs: &Self) -> Ordering {
        self.score.total_cmp(&rhs.score).then(self.id.cmp(&rhs.id))
    }
}

struct Top {
    heap: BinaryHeap<Hit>,
    k: usize,
    weights: Vec<f64>,
    row: Vec<f64>,
    cut: f64,
    guard: f64,
}
impl Top {
    fn new(k: usize, weights: Vec<f64>) -> Self {
        let n = weights.len();
        // Positive finite terms. Each sum has at most n rounded additions.
        // Leave room on both sides for different reduction order and the
        // scalar vs vector contraction of the IDF multiply in bm25.c.
        let guard = (1. - (2. * n as f64 + 4.) * f64::EPSILON).max(0.);
        Self {
            heap: BinaryHeap::new(),
            k,
            weights,
            row: vec![0.; n],
            cut: 0.,
            guard,
        }
    }

    fn offer(&mut self, (id, norm): (i64, f64), counts: &mut Counts) {
        counts.scored += 1;
        let hit = Hit {
            score: score(&self.weights, &self.row, norm),
            id,
        };
        if self.heap.len() < self.k {
            self.heap.push(hit);
        } else if hit < *self.heap.peek().unwrap() {
            *self.heap.peek_mut().unwrap() = hit;
        } else {
            return;
        }
        if self.heap.len() == self.k {
            self.cut = -self.heap.peek().unwrap().score * self.guard;
        }
    }
}

struct Cursor<'a> {
    col: usize,
    block: &'a Block,
    freq: &'a [u32],
    mask: u128,
}
impl Cursor<'_> {
    fn put(&self, bit: u128, row: &mut [f64]) {
        let rank = (self.block.mask & (bit - 1)).count_ones() as usize;
        row[self.col] = self.freq[rank] as f64;
    }
}

// Block-local WAND. No cursor crosses the window until its local upper
// bound is replaced. Pivot seeks remove only documents below the cutoff.
fn wand(cursors: &mut [Cursor<'_>], docs: &[(i64, f64)], top: &mut Top, counts: &mut Counts) {
    let mut n = cursors.len();
    while n > 0 {
        let active = &mut cursors[..n];
        active.sort_unstable_by_key(|c| c.mask.trailing_zeros());
        let mut bound = 0.;
        let Some(pivot) = active.iter().position(|c| {
            bound += c.block.upper;
            bound >= top.cut
        }) else {
            break;
        };
        let doc = active[pivot].mask.trailing_zeros();
        if active[0].mask.trailing_zeros() != doc {
            counts.pivots += 1;
            for cur in &mut active[..pivot] {
                cur.mask &= u128::MAX << doc;
            }
        } else {
            top.row.fill(0.);
            let bit = 1u128 << doc;
            for cur in active.iter_mut().take_while(|c| c.mask & bit != 0) {
                cur.put(bit, &mut top.row);
                cur.mask ^= bit;
            }
            top.offer(docs[doc as usize], counts);
        }
        let mut i = 0;
        while i < n {
            if active[i].mask == 0 {
                n -= 1;
                active.swap(i, n);
            } else {
                i += 1;
            }
        }
    }
}

// Within each window the lowest-impact prefix can never reach the heap
// threshold alone. Only essential lists generate candidates. Probe optional
// lists only when the essential hits plus the optional bound can compete.
// Their masks give an inexpensive tighter bound before exact evaluation.
fn maxscore(
    cursors: &mut [Cursor<'_>],
    docs: &[(i64, f64)],
    top: &mut Top,
    counts: &mut Counts,
    prune: bool,
) {
    let mut split = 0;
    let mut prefix = 0.;
    if prune {
        cursors.sort_unstable_by(|a, b| a.block.upper.total_cmp(&b.block.upper));
        while split < cursors.len() && prefix + cursors[split].block.upper < top.cut {
            prefix += cursors[split].block.upper;
            split += 1;
        }
        counts.nonessential += split;
    }
    let (optional, essential) = cursors.split_at(split);
    let mut candidates = essential.iter().fold(0u128, |bits, c| bits | c.mask);
    // Transpose the doc masks into matching-term masks for ordinary ORs.
    // Every bound is still guarded and the final reduction uses query order.
    if prune && cursors.len() <= u64::BITS as usize && cursors.len() > 1 {
        let mut matches = [0u64; WIDTH];
        for (i, c) in cursors.iter().enumerate() {
            let mut bits = c.mask & candidates;
            while bits != 0 {
                matches[bits.trailing_zeros() as usize] |= 1u64 << i;
                bits &= bits - 1;
            }
        }
        while candidates != 0 {
            let d = candidates.trailing_zeros() as usize;
            let bit = 1u128 << d;
            candidates ^= bit;
            let mut hit = matches[d];
            let mut bound = 0.;
            while hit != 0 {
                bound += cursors[hit.trailing_zeros() as usize].block.upper;
                hit &= hit - 1;
            }
            if bound < top.cut {
                continue;
            }
            top.row.fill(0.);
            hit = matches[d];
            while hit != 0 {
                cursors[hit.trailing_zeros() as usize].put(bit, &mut top.row);
                hit &= hit - 1;
            }
            top.offer(docs[d], counts);
        }
        return;
    }
    while candidates != 0 {
        let d = candidates.trailing_zeros();
        let bit = 1u128 << d;
        candidates ^= bit;
        top.row.fill(0.);
        let mut bound = 0.;
        for c in essential.iter().filter(|c| c.mask & bit != 0) {
            c.put(bit, &mut top.row);
            bound += c.block.upper;
        }
        if prune && bound + prefix < top.cut {
            continue;
        }
        for c in optional.iter().rev().filter(|c| c.mask & bit != 0) {
            c.put(bit, &mut top.row);
            bound += c.block.upper;
        }
        if !prune || bound >= top.cut {
            top.offer(docs[d as usize], counts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_tied_rows_displace_earlier_ids_even_across_windows() {
        let count = WIDTH * 3 + 1;
        let rows = (1..=count as i64)
            .rev()
            .map(|id| (id, 1.))
            .collect::<Vec<_>>();
        let docs = (0..count as u32).collect::<Vec<_>>();
        let mut index = Blocks::default();
        index
            .lists
            .insert(b"tie".to_vec(), List::build(&rows, &docs, &vec![1; count]));
        let expected = score(&[idf(count, count); 9], &[1.; 9], 1.);
        for method in [Method::Scan, Method::Wand, Method::MaxScore] {
            let mut measures = Counts::default();
            let hits = index.rank(&rows, &["tie"; 9], 3, method, &mut measures);
            assert_eq!(hits, [(1, expected), (2, expected), (3, expected)]);
            assert_eq!(measures.scored, count);
        }
    }
}
