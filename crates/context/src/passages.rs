//! Query-specific passage selection over a parent memory. Lexical and dense
//! ranks complement each other without changing review state or source identity.
use crate::retrieval::terms;
use memora_memory::{
    Memory,
    passage::{self, Passage},
};
use std::collections::HashMap;

pub(crate) type Selections = HashMap<i64, Vec<Passage>>;

const MAX_PASSAGES_PER_RECORD: usize = 2;
const MIN_FITTED_BYTES: usize = 128;

pub(crate) fn rank(memory: &Memory, query: &str, dense: &[Passage]) -> Vec<Passage> {
    let passages = passage::split(&memory.content);
    if passages.len() <= 1 {
        return passages;
    }
    let keys = terms(query);
    let mut lexical = passages
        .iter()
        .copied()
        .map(|p| {
            let words = terms(p.text(&memory.content).unwrap_or_default());
            (p, keys.intersection(&words).count())
        })
        .filter(|(_, count)| *count > 0)
        .collect::<Vec<_>>();
    lexical.sort_by_key(|(p, count)| (std::cmp::Reverse(*count), p.start));
    let lexical = lexical.into_iter().map(|(p, _)| p).collect::<Vec<_>>();
    let mut ranked = passages
        .into_iter()
        .map(|p| {
            let rank = |items: &[Passage]| {
                items
                    .iter()
                    .position(|item| *item == p)
                    .map_or(0., |i| 1. / (1. + i as f32))
            };
            (p, rank(&lexical) + rank(dense))
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.start.cmp(&b.start)));
    let mut result = Vec::new();
    for (span, score) in ranked {
        if !result.is_empty() && (score == 0. || result.len() == MAX_PASSAGES_PER_RECORD) {
            break;
        }
        // Near-duplicate windows should not consume a second evidence slot.
        if result.iter().any(|p: &Passage| {
            let overlap = p.end.min(span.end).saturating_sub(p.start.max(span.start));
            overlap * 2 >= (span.end - span.start).min(p.end - p.start)
        }) {
            continue;
        }
        result.push(span);
    }
    result
}

pub(crate) fn merge(mut spans: Vec<Passage>) -> Vec<Passage> {
    spans.sort_by_key(|span| span.start);
    let mut result: Vec<Passage> = Vec::new();
    for span in spans {
        if let Some(last) = result.last_mut()
            && last.end >= span.start
        {
            last.end = last.end.max(span.end);
        } else {
            result.push(span);
        }
    }
    result
}

/// Select a smaller source window when the remaining context budget is tighter
/// than the indexed passage. Prefer query-bearing words, then the original order.
pub(crate) fn fit(content: &str, span: Passage, query: &str, budget: usize) -> Option<Passage> {
    let text = span.text(content)?;
    if text.len() <= budget {
        return Some(span);
    }
    if budget < MIN_FITTED_BYTES {
        return None;
    }
    let keys = terms(query);
    let mut best: Option<(Passage, usize)> = None;
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + budget).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            break;
        }
        let window = &text[start..end];
        let count = keys.intersection(&terms(window)).count();
        if best.is_none_or(|(_, score)| count > score) {
            best = Some((
                Passage {
                    start: span.start + start,
                    end: span.start + end,
                },
                count,
            ));
        }
        if end == text.len() {
            break;
        }
        start += budget / 2;
        while !text.is_char_boundary(start) {
            start += 1;
        }
    }
    best.map(|(span, _)| span)
}
