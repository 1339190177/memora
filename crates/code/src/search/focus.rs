//! Issue reports often bury the operation under reproduction steps. Keep
//! the raw task for exact matches, passages and full-text recall. Retrieve
//! the heading and late diagnostics independently without extra model calls.
use super::{CodeIndex, Scores, query, terms};
use anyhow::Result;
use std::collections::BTreeSet;

pub(super) struct Focus<'a> {
    title: &'a str,
    detail: String,
    clues: String,
}

impl<'a> Focus<'a> {
    pub(super) fn split(task: &'a str) -> Option<(&'a str, impl Iterator<Item = &'a str>)> {
        let mut lines = task
            .lines()
            .flat_map(|line| line.split("\\n"))
            .map(str::trim)
            .filter(|s| !s.starts_with("<!--"));
        let first = lines.find(|s| !s.is_empty())?;
        let markdown = first
            .trim_start_matches('#')
            .starts_with(char::is_whitespace);
        let title = if markdown && first.ends_with([':', '：']) {
            lines.find(|s| !s.is_empty())?
        } else {
            first
        };
        // A plain multi-line question may name a file on any line.
        // Only infer a heading from document structure.
        let mut body = lines.peekable();
        if !markdown
            && !body.peek()?.is_empty()
            && !body.clone().any(|s| {
                s.starts_with("--- ")
                    || s.starts_with("```")
                    || (s.starts_with('#')
                        && s.trim_start_matches('#').starts_with(char::is_whitespace))
            })
        {
            return None;
        }
        let mut body = body
            .filter(|s| !s.is_empty() && !s.starts_with("- [x]") && !s.starts_with("- [ ]"))
            .peekable();
        body.peek()?;
        Some((title, body))
    }

    pub(super) fn parse(task: &'a str) -> Option<Self> {
        let (title, lines) = Self::split(task)?;
        let mut seen = BTreeSet::from([title]);
        let mut identifiers = BTreeSet::new();
        let mut details = Vec::new();
        for line in lines.filter(|line| seen.insert(line)) {
            details.push(line);
            identifiers.extend(
                line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|word| super::intent::compound_identifier(word)),
            );
        }
        if details.is_empty() {
            return None;
        }
        Some(Self {
            title,
            detail: details.join("\n"),
            clues: identifiers.into_iter().collect::<Vec<_>>().join(" "),
        })
    }

    #[cfg(any(test, feature = "local-model"))]
    pub(super) fn dense(&self) -> String {
        format!("{}\n{}", self.title, self.detail)
    }

    pub(super) fn retrieve(&self, index: &CodeIndex<'_>, scores: &mut Scores) -> Result<()> {
        let lookup = index.document_lookup()?;
        let support = if self.clues.is_empty() {
            &self.detail
        } else {
            &self.clues
        };
        let mut seen = BTreeSet::new();
        for text in [self.title, support] {
            let q = query(text);
            if q.is_empty() || !seen.insert(q.clone()) {
                continue;
            }
            // One vote per distinct channel. BM25 already uses the
            // project index to discriminate rare terms from common ones.
            for (i, id) in index.definition_ids(lookup, &q)?.into_iter().enumerate() {
                scores.entry(id).or_default().focus += super::recall::rr(i + 1);
            }
        }
        Ok(())
    }

    pub(super) fn stems(&self) -> BTreeSet<String> {
        super::query_terms(&terms(self.title))
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_heading_and_unique_tail_survive_repeated_logs() {
        for body in ["a_b c_d e_f g_h i_j k_l m_n", "同步失败，重试"] {
            for log in [
                format!("{body}\n{body}\nrestoreCache()"),
                format!("restoreCache()\n{body}\n{body}"),
            ] {
                let text = format!("# 同步\n{log}");
                let focus = Focus::parse(&text).unwrap();
                assert!(focus.clues.contains("restoreCache"));
                assert!(focus.detail.matches(body).count() <= 1);
            }
        }
    }

    #[test]
    fn keeps_late_diagnostic_after_reproduction_noise() {
        let text = format!(
            "## Title:\nMissing account preferences\n{}\nReadError: invalid token\nloadCache()",
            "ignored body\n".repeat(180)
        );
        let focus = Focus::parse(&text).unwrap();
        assert_eq!(focus.title, "Missing account preferences");
        assert_eq!(focus.detail.matches("ignored body").count(), 1);
        assert!(focus.dense().contains("ReadError: invalid token"));
        assert!(focus.clues.contains("loadCache"));
        assert!(Focus::parse("simple query").is_none());
        assert!(Focus::parse(&"界".repeat(190)).is_none());
        assert!(
            Focus::parse(
                "Find client
See queue.py"
            )
            .is_none()
        );
        let long = format!(
            "# {}
末尾 restoreCache()",
            "标题".repeat(150)
        );
        assert!(Focus::parse(&long).unwrap().clues.contains("restoreCache"));
    }
}
