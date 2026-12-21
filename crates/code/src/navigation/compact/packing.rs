//! Fill residual space after the ranked prefix with whole evidence blocks.
//! Quantized weights bound the DP even for large byte limits. Exact wire
//! validation by the caller covers BPE boundaries and range merging.
use super::*;
use std::ops::Range;

const CAP: usize = 256;
const LOOKAHEAD: usize = 32;

fn choose(items: &[(usize, usize)]) -> u32 {
    let mut best = [(0, 0); CAP + 1];
    for (i, &(cost, gain)) in items.iter().take(LOOKAHEAD).enumerate() {
        for room in (cost..=CAP).rev() {
            let (value, mask) = best[room - cost];
            if value + gain > best[room].0 {
                best[room] = (value + gain, mask | (1 << i));
            }
        }
    }
    best[CAP].1
}

impl Plan {
    pub(super) fn additions(
        &self,
        order: &[(usize, usize)],
        boundaries: &[usize],
        kept: Range<usize>,
        bytes: usize,
        tokens: Option<usize>,
    ) -> Vec<Range<usize>> {
        if bytes < 4 || tokens.is_some_and(|n| n < 2) || kept.end == order.len() {
            return vec![];
        }
        let covered: HashSet<_> = order[kept.clone()].iter().copied().collect();
        let mut start = kept.end;
        let mut choices = Vec::new();
        let mut weights = Vec::new();
        for &end in boundaries.iter().filter(|&&n| n > kept.end).take(LOOKAHEAD) {
            let block = start..end;
            start = end;
            let (file, _) = order[block.start];
            let mut ends = order[block.clone()].iter().map(|&(_, n)| n).peekable();
            let mut size = 0;
            let mut bpe = 0;
            let mut useful = 0;
            while let Some(first) = ends.next() {
                let mut last = first;
                while ends.next_if_eq(&(last + 1)).is_some() {
                    last += 1;
                }
                let adjacent =
                    covered.contains(&(file, first - 1)) || covered.contains(&(file, last + 1));
                if !adjacent {
                    size += 115 + self.files[file].path.len();
                    bpe += 50 + self.files[file].path.len() / 3;
                }
                for line in &self.files[file].lines[first - 1..last] {
                    size += line.len() + 2;
                    if size > bytes {
                        break;
                    }
                    if tokens.is_some() {
                        bpe += token_count(line) + 1;
                    }
                    useful += usize::from(line.trim().len() > 2);
                }
                if size > bytes {
                    break;
                }
            }
            let mut weight = (size * CAP).div_ceil(bytes);
            if let Some(limit) = tokens {
                weight = weight.max((bpe * CAP).div_ceil(limit));
            }
            let gain = (LOOKAHEAD - weights.len()) * (1 + useful.min(6));
            weights.push((weight, gain));
            choices.push(block);
        }
        let mask = choose(&weights);
        choices
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| (mask & (1 << i) != 0).then_some(r))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn knapsack_prefers_two_complete_blocks_and_never_reuses_one() {
        assert_eq!(choose(&[(210, 10), (128, 7), (128, 6), (257, 99)]), 6);
        assert_eq!(choose(&[(256, 4), (256, 4)]), 1);
        assert_eq!(choose(&[(257, 9)]), 0);
    }
}
