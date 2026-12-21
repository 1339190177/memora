//! Derived, source-addressable passages. Memory identity and approval stay on the parent.
use serde::{Deserialize, Serialize};

pub const MAX_CHARS: usize = 1600;
const OVERLAP_CHARS: usize = 160;
const MAX_BYTES: usize = 3072;
const MAX_HEADER_BYTES: usize = 200;

/// UTF-8 byte offsets into the original memory content (end is exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Passage {
    pub start: usize,
    pub end: usize,
}

impl Passage {
    pub fn text(self, content: &str) -> Option<&str> {
        content.get(self.start..self.end)
    }
}

/// Prefer complete lines and words near the window boundary; hard-wrap only
/// when the record has no appropriate boundary. Every source byte is covered.
pub fn split(content: &str) -> Vec<Passage> {
    if content.is_empty() {
        return Vec::new();
    }
    if content.len() <= MAX_CHARS {
        return vec![Passage {
            start: 0,
            end: content.len(),
        }];
    }
    let chars: Vec<_> = content.char_indices().collect();
    let offset = |i: usize| chars.get(i).map_or(content.len(), |(at, _)| *at);
    let mut passages = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut cap = (start + MAX_CHARS).min(chars.len());
        while offset(cap) - offset(start) > MAX_BYTES {
            cap -= 1;
        }
        let end = if cap == chars.len() {
            cap
        } else {
            let preferred = start + (cap - start) * 3 / 4;
            let boundary = |predicate: fn(char) -> bool| {
                (preferred..cap)
                    .rev()
                    .find(|&i| predicate(chars[i].1))
                    .map(|i| i + 1)
            };
            boundary(|c| c == '\n')
                .or_else(|| boundary(char::is_whitespace))
                .unwrap_or(cap)
        };
        passages.push(Passage {
            start: offset(start),
            end: offset(end),
        });
        if end == chars.len() {
            break;
        }
        start = end - OVERLAP_CHARS;
    }
    passages
}

/// A short leading line can be a title or other record-level context. Include
/// it with later passages, without inventing metadata or copying an entire prefix.
pub fn header(content: &str) -> Option<Passage> {
    let end = content.find('\n')?;
    (end > 0 && end <= MAX_HEADER_BYTES).then_some(Passage { start: 0, end })
}

pub fn render(content: &str, passages: &[Passage]) -> Option<String> {
    let mut result = String::new();
    let mut previous_end = 0;
    for passage in passages {
        if passage.start < previous_end || passage.start >= passage.end {
            return None;
        }
        if passage.start != previous_end {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str("…\n");
        }
        result.push_str(passage.text(content)?);
        previous_end = passage.end;
    }
    if previous_end < content.len() {
        result.push_str("\n…");
    }
    Some(result)
}

/// Scoring text remains a verbatim passage, with an optional source header.
pub fn scoring_text(content: &str, passage: Passage) -> String {
    let text = passage.text(content).unwrap_or_default();
    match header(content).filter(|h| h.end <= passage.start) {
        Some(h) => format!("{}\n{}", h.text(content).unwrap_or_default(), text),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passages_cover_unicode_and_preserve_source_offsets() {
        let content = format!("标题\n{}\n{}", "中文 words ".repeat(400), "🦀".repeat(2200));
        let ranges = split(&content);
        assert!(ranges.len() > 2);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges.last().unwrap().end, content.len());
        for pair in ranges.windows(2) {
            assert!(pair[0].start < pair[1].start && pair[0].end >= pair[1].start);
        }
        for span in &ranges {
            assert!(span.text(&content).unwrap().chars().count() <= MAX_CHARS);
            assert!(span.end - span.start <= MAX_BYTES);
        }
        let later = ranges[1];
        assert!(scoring_text(&content, later).starts_with("标题\n"));
        assert_eq!(split("short é")[0].text("short é"), Some("short é"));
    }
}
