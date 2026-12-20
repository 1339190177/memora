//! FTS5 semantics over Tantivy postings. No SQLite index or candidate shortlist.
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tantivy::{
    DocSet, InvertedIndexReader, SegmentReader, TERMINATED,
    postings::Postings,
    schema::{Field, IndexRecordOption, Term},
    tokenizer::Token,
};

unsafe extern "C" {
    fn memora_bm25(count: i32, idf: *const f64, freq: *const f64, norm: f64) -> f64;
}
const B: f64 = 0.75;
pub(crate) const WEIGHTS: [u32; 3] = [8, 3, 1];

pub(crate) fn norm(length: f64, avg: f64) -> f64 {
    if avg > 0. {
        1.0 - B + B * length / avg
    } else {
        0.
    }
}

pub fn idf(n: usize, hits: usize) -> f64 {
    let df = hits as f64;
    let value = ((n as f64 - df + 0.5) / (df + 0.5)).ln();
    if value <= 0.0 { 1e-6 } else { value }
}

#[inline]
pub fn score(idfs: &[f64], row: &[f64], norm: f64) -> f64 {
    assert_eq!(idfs.len(), row.len());
    // SAFETY: The C loop reads count elements from each slice and retains neither.
    unsafe {
        memora_bm25(
            i32::try_from(row.len()).expect("query width"),
            idfs.as_ptr(),
            row.as_ptr(),
            norm,
        )
    }
}

pub struct Stats {
    pub rows: Vec<(i64, f64)>,
    pub(crate) indexes: Vec<Arc<InvertedIndexReader>>,
}

impl Stats {
    pub fn load(segment: &SegmentReader, fields: &[Field; 3]) -> Result<Self> {
        ensure!(
            segment.num_docs() == segment.max_doc(),
            "live snapshot required"
        );
        let indexes = fields
            .iter()
            .map(|&field| segment.inverted_index(field))
            .collect::<tantivy::Result<Vec<_>>>()?;
        let ids = segment.fast_fields().u64("rowid")?;
        let lengths = segment.fast_fields().u64("length")?;
        let total = indexes
            .iter()
            .map(|index| index.total_num_tokens())
            .sum::<u64>();
        let avg = total as f64 / segment.num_docs() as f64;
        let mut rows = Vec::new();
        let mut sum = 0;
        for doc in 0..segment.num_docs() {
            let length = lengths.first(doc).context("missing length")?;
            sum += length;
            let norm = norm(length as f64, avg);
            rows.push((ids.first(doc).context("missing rowid")?.try_into()?, norm));
        }
        ensure!(
            sum == total,
            "analyzed length differs from indexed token count"
        );
        Ok(Self { rows, indexes })
    }

    // Each group is one OR alternative. Only AND alternatives need to
    // intersect matches before adding their component scores.
    pub fn rank(
        &self,
        fields: &[Field; 3],
        body: bool,
        groups: &[Vec<Vec<Token>>],
        k: usize,
    ) -> Result<Vec<(i64, f64)>> {
        let n = self.rows.len();
        let count: usize = groups.iter().map(Vec::len).sum();
        let mut idfs = Vec::with_capacity(count);
        let mut freq = vec![0u32; n];
        let mut touched = Vec::new();
        // Sparse row chains avoid a num_matches × num_phrases matrix.
        struct Entry {
            col: usize,
            tf: u32,
            previous: Option<std::num::NonZeroUsize>,
        }
        let mut heads = vec![None; n];
        let mut entries = Vec::new();
        let mut candidates = Vec::new();
        let mut put = |doc: usize, col: usize, tf: u32| {
            if heads[doc].is_none() {
                candidates.push(doc);
            }
            entries.push(Entry {
                col,
                tf,
                previous: heads[doc],
            });
            heads[doc] = std::num::NonZeroUsize::new(entries.len());
        };
        for group in groups {
            let base = idfs.len();
            let mut intersection = Vec::<Vec<(usize, u32)>>::new();
            for phrase in group {
                for (i, &field) in fields.iter().enumerate().skip(if body { 2 } else { 0 }) {
                    let mut add = |doc: u32, count: u32| {
                        let d = doc as usize;
                        if freq[d] == 0 {
                            touched.push(d);
                        }
                        freq[d] += count * WEIGHTS[i];
                    };
                    collect(&self.indexes[i], field, phrase, &mut add)?;
                }
                let idf = idf(n, touched.len());
                let col = idfs.len();
                idfs.push(idf);
                let mut hits = Vec::new();
                for d in touched.drain(..) {
                    let tf = std::mem::take(&mut freq[d]);
                    if group.len() == 1 {
                        put(d, col, tf);
                    } else {
                        hits.push((d, tf));
                    }
                }
                if group.len() > 1 {
                    intersection.push(hits);
                }
            }
            if let Some(first) = intersection.first() {
                // AND groups use only the body column, so lists are in docid order.
                let mut values = Vec::new();
                for &(doc, _) in first {
                    values.clear();
                    for list in &intersection {
                        let Ok(i) = list.binary_search_by_key(&doc, |hit| hit.0) else {
                            break;
                        };
                        values.push(list[i].1);
                    }
                    if values.len() == group.len() {
                        for (i, &tf) in values.iter().enumerate() {
                            put(doc, base + i, tf);
                        }
                    }
                }
            }
        }
        let mut scores = vec![0.0; n];
        let mut row = vec![0.0; count];
        for &doc in &candidates {
            row.fill(0.0);
            let mut cursor = heads[doc];
            while let Some(link) = cursor {
                let entry = &entries[link.get() - 1];
                row[entry.col] = entry.tf as f64;
                cursor = entry.previous;
            }
            scores[doc] = score(&idfs, &row, self.rows[doc].1);
        }
        let cmp = |&a: &usize, &b: &usize| {
            scores[a]
                .total_cmp(&scores[b])
                .then_with(|| self.rows[a].0.cmp(&self.rows[b].0))
        };
        if candidates.len() > k {
            candidates.select_nth_unstable_by(k, cmp);
            candidates.truncate(k);
        }
        candidates.sort_unstable_by(cmp);
        Ok(candidates
            .into_iter()
            .map(|d| (self.rows[d].0, scores[d]))
            .collect())
    }
}

fn collect(
    index: &InvertedIndexReader,
    field: Field,
    tokens: &[Token],
    add: &mut impl FnMut(u32, u32),
) -> Result<()> {
    let term = |t: &Token| Term::from_field_text(field, &t.text);
    if tokens.is_empty() {
        return Ok(());
    }
    if let [token] = tokens {
        if let Some(mut blocks) =
            index.read_block_postings(&term(token), IndexRecordOption::WithFreqs)?
        {
            let mut left = blocks.doc_freq() as usize;
            while left > 0 {
                let len = blocks.block_len();
                ensure!(len > 0 && len <= left, "invalid postings block");
                for (&d, &f) in blocks.docs()[..len].iter().zip(&blocks.freqs()[..len]) {
                    add(d, f);
                }
                left -= len;
                if left > 0 {
                    blocks.advance();
                }
            }
        }
        return Ok(());
    }
    // Exact contiguous positions, including overlapping occurrences.
    let mut lists = Vec::new();
    for token in tokens {
        let Some(list) =
            index.read_postings(&term(token), IndexRecordOption::WithFreqsAndPositions)?
        else {
            return Ok(());
        };
        lists.push(list);
    }
    let (first, rest) = lists.split_first_mut().unwrap();
    let (mut starts, mut positions) = (Vec::new(), Vec::new());
    while first.doc() != TERMINATED {
        let doc = first.doc();
        first.positions(&mut starts);
        for (i, list) in rest.iter_mut().enumerate() {
            if list.doc() > doc || list.seek(doc) != doc {
                starts.clear();
                break;
            }
            list.positions(&mut positions);
            starts.retain(|pos| positions.binary_search(&(pos + i as u32 + 1)).is_ok());
            if starts.is_empty() {
                break;
            }
        }
        if !starts.is_empty() {
            add(doc, starts.len() as u32);
        }
        first.advance();
    }
    Ok(())
}
