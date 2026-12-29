//! Generic, offline lexical expansion. See scripts/build_code_dictionary.py.
use crate::search::han;
use std::{collections::HashMap, sync::LazyLock};

pub(crate) const DATA: &[u8] = include_bytes!("../data/zh-en.tsv.zst");

static TEXT: LazyLock<String> = LazyLock::new(|| {
    String::from_utf8(zstd::stream::decode_all(DATA).expect("embedded dictionary"))
        .expect("UTF-8 dictionary")
});

static FORWARD: LazyLock<HashMap<&str, &str>> =
    LazyLock::new(|| TEXT.lines().filter_map(|s| s.split_once('\t')).collect());

static REVERSE: LazyLock<HashMap<&str, Vec<&str>>> = LazyLock::new(|| {
    let mut index = HashMap::<_, Vec<_>>::new();
    for line in TEXT.lines() {
        let mut parts = line.split('\t');
        let zh = parts.next().unwrap();
        for en in parts {
            index.entry(en).or_default().push(zh);
        }
    }
    index
});

pub(crate) fn senses(word: &str) -> impl Iterator<Item = &'static str> {
    REVERSE.get(word).into_iter().flatten().copied().take(8)
}

#[derive(Default)]
pub(crate) struct Translation {
    pub branch: Option<String>,
    extra: String,
}

impl Translation {
    pub fn prompt(&self, q: &str) -> String {
        if self.extra.is_empty() {
            q.to_owned()
        } else {
            format!("{q} {}", self.extra)
        }
    }
}

pub(crate) fn translate(q: &str, dense: bool) -> Translation {
    match std::env::var("MEMORA_CODE_DICTIONARY").as_deref() {
        Ok("0") => Translation::default(),
        Ok("1") => lookup(q),
        _ if dense => Translation::default(),
        _ => lookup(q),
    }
}

// Runs are already split on non-Han code points. Each character accepted
// by han() occupies exactly three UTF-8 bytes.
fn longest(run: &str) -> Option<(&str, &'static str)> {
    (2..=8.min(run.len() / 3)).rev().find_map(|n| {
        let term = &run[..3 * n];
        FORWARD.get(term).map(|&entry| (term, entry))
    })
}

fn lookup(q: &str) -> Translation {
    if !q.chars().any(han) {
        return Translation::default();
    }
    let mut words = Vec::new();
    for mut run in q.split(|c| !han(c)) {
        // All characters accepted by han() are three-byte UTF-8.
        while run.len() >= 6 && words.len() < 24 {
            if let Some((term, en)) = longest(run) {
                for word in en.split_whitespace() {
                    if words.len() < 24
                        && !words.contains(&word)
                        && !crate::search::query(word).is_empty()
                    {
                        words.push(word);
                    }
                }
                run = &run[term.len()..];
            } else {
                run = &run[3..];
            }
        }
    }
    let extra = words.join(" ");
    if extra.is_empty() || q.len() + extra.len() + 1 > 4096 {
        return Translation::default();
    }
    let ascii = q
        .split(|c: char| !c.is_ascii())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let branch = format!("{ascii} {extra}").trim().to_owned();
    if memora_storage::sensitive(&branch) {
        return Translation::default();
    }
    Translation {
        branch: Some(branch),
        extra,
    }
}

/// Short descriptions often omit the adjectival particle. Use related forms
/// only as local hypotheses, never as new search terms or file votes.
pub(crate) fn local_forms(q: &str) -> std::collections::BTreeSet<&'static str> {
    let mut forms = std::collections::BTreeSet::new();
    if q.len() > 108
        || !q.chars().any(han)
        || q.chars()
            .any(|c| c.is_ascii_alphanumeric() || matches!(c, '\n' | '`' | '/' | '_'))
        || std::env::var("MEMORA_CODE_DICTIONARY").as_deref() == Ok("0")
    {
        return forms;
    }
    for mut run in q.split(|c| !han(c)) {
        while run.len() >= 6 && forms.len() < 24 {
            let Some((term, entry)) = longest(run) else {
                run = &run[3..];
                continue;
            };
            let adjective = format!("{term}的");
            for senses in std::iter::once(entry).chain(FORWARD.get(adjective.as_str()).copied()) {
                for word in senses.split_whitespace().take(2) {
                    if forms.len() < 24
                        && word.len() >= 4
                        && word.bytes().all(|c| c.is_ascii_lowercase())
                    {
                        forms.insert(word);
                    }
                }
            }
            run = &run[term.len()..];
        }
    }
    forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_local_forms_stay_out_of_the_upstream_query() {
        let q = "共享文件";
        let forms = local_forms(q);
        if std::env::var("MEMORA_CODE_DICTIONARY").as_deref() != Ok("0") {
            assert!(forms.contains("shared") && forms.contains("share"));
        }
        assert!(!lookup(q).prompt(q).contains("shared"));
        for skip in [
            "Client 共享",
            "共享/缓存",
            "共享\n目录",
            "shared",
            &"共享".repeat(19),
        ] {
            assert!(local_forms(skip).is_empty());
        }
    }

    #[test]
    fn mixed_query_is_preserved_and_translation_is_bounded() {
        let q = "给 SortKey::from_str 排序排序";
        let t = lookup(q);
        assert!(t.prompt(q).starts_with(q));
        let branch = t.branch.unwrap();
        assert!(branch.contains("SortKey::from_str"));
        assert_eq!(
            branch.split_whitespace().filter(|s| *s == "sort").count(),
            1
        );
        assert!(lookup("SortKey::from_str").branch.is_none());
        assert!(lookup("龘龘").branch.is_none());
        assert!(lookup(&"排序".repeat(682)).branch.is_none());
    }
}
