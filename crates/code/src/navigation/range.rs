//! One contiguous, version-bound interval per file. Keep the matching passage
//! even when an enclosing declaration or a nearby guard is too large.
use super::Declaration;
use crate::search::terms;
use std::collections::HashSet;

const MAX_LINES: usize = 96;
const MAX_BYTES: usize = 6144;

pub(super) fn assemble(
    src: &str,
    query: &str,
    start: usize,
    end: usize,
    outline: &[Declaration],
) -> (usize, usize) {
    if outline.is_empty() || end - start >= MAX_LINES {
        return (start, end);
    }
    let base = start.saturating_sub(MAX_LINES).max(1);
    let lines: Vec<_> = src.lines().skip(base - 1).take(2 * MAX_LINES).collect();
    if end - base >= lines.len() {
        return (start, end);
    }
    let fits = |a: usize, b: usize| {
        a >= base
            && b >= a
            && b - a < MAX_LINES
            && b - base < lines.len()
            && lines[a - base..=b - base]
                .iter()
                .map(|l| l.len() + 1)
                .sum::<usize>()
                <= MAX_BYTES
            && !lines[a - base..=b - base]
                .iter()
                .any(|l| memora_storage::sensitive(l))
    };
    let functions = || {
        outline
            .iter()
            .filter(|d| d.kind == "function" && d.start > 0 && d.end >= d.start)
    };
    // Nested callbacks can be just the matching line. Prefer the enclosing
    // operation when it also fits on one read page.
    let mut span = (start, end);
    for d in functions().filter(|d| d.start <= end && d.end >= start) {
        let bounds = (span.0.min(d.start), span.1.max(d.end));
        if fits(bounds.0, bounds.1) {
            span = bounds;
        } else if d.start < span.0 && d.end >= span.1 {
            let first = d.start.max(span.0.saturating_sub(24)).max(base);
            for n in (first..span.0).rev() {
                let line = lines[n - base].trim_start();
                if [
                    "if ", "if(", "match ", "switch ", "case ", "guard ", "elif ", "unless ",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
                {
                    let from = n.saturating_sub(1).max(first);
                    if fits(from, span.1) {
                        span.0 = from;
                    }
                    break;
                }
            }
        }
    }
    // Prefer complementary query terms. Avoid spending the read budget on
    // distant helpers unless they add several distinct terms from the task.
    let words = terms(query);
    let wanted: HashSet<_> = words
        .split_whitespace()
        .filter(|w| {
            w.len() >= 4
                && !matches!(
                    *w,
                    "this"
                        | "that"
                        | "when"
                        | "where"
                        | "with"
                        | "from"
                        | "return"
                        | "function"
                        | "self"
                        | "which"
                )
        })
        .collect();
    if wanted.len() < 3 || !fits(span.0, span.1) {
        return span;
    }
    let tokens = |a: usize, b: usize| terms(&lines[a - base..=b - base].join(" "));
    let text = tokens(span.0, span.1);
    let seen: HashSet<_> = text.split_whitespace().collect();
    let mut best = None;
    for d in functions() {
        if d.end >= span.0 && d.start <= span.1 {
            continue;
        }
        let bounds = (span.0.min(d.start), span.1.max(d.end));
        if !fits(bounds.0, bounds.1) {
            continue;
        }
        let gap = d
            .start
            .saturating_sub(span.1)
            .max(span.0.saturating_sub(d.end));
        let body = tokens(d.start, d.end);
        let signature = terms(&d.signature);
        let mut added = 0;
        let mut named = 0;
        let mut shared = 0;
        for &word in &wanted {
            if !body
                .split_whitespace()
                .any(|w| w == word || (w.len() >= 4 && word.starts_with(w)))
            {
                continue;
            }
            if seen.contains(word) {
                shared += 1;
            } else {
                added += 1;
                named += usize::from(
                    signature
                        .split_whitespace()
                        .any(|w| w.len() >= 4 && word.starts_with(w)),
                );
            }
        }
        if (gap <= 16 && named > 0)
            || (added >= 3 && shared >= 2)
            || (gap <= 2 && shared >= 2 && d.end - d.start <= 16)
        {
            let score = (added + named, shared, std::cmp::Reverse(gap));
            if best.is_none_or(|(old, _)| score > old) {
                best = Some((score, bounds));
            }
        }
    }
    best.map_or(span, |(_, bounds)| bounds)
}
