//! Resolve competing definitions, using the declaration of the verified
//! symbol. Never infer a modifier from an occurrence in the method body.
use super::{Hit, Query, digest, read};
use std::{collections::HashMap, path::Path};

fn execution(text: &str) -> Option<bool> {
    let words = super::terms(text);
    let has = |root: &str| {
        words.split_whitespace().any(|w| {
            w == root
                || w.strip_prefix(root)
                    .is_some_and(|s| matches!(s, "hronous" | "hronously"))
        })
    };
    let mentions = |stem: &str| {
        text.chars().any(super::han) && crate::dictionary::senses(stem).any(|s| text.contains(s))
    };
    let asynchronous = has("async") || mentions("asynchronization");
    let synchronous = has("sync") || mentions("synchronous");
    (asynchronous != synchronous).then_some(asynchronous)
}

fn python_async(hit: &Hit) -> Option<bool> {
    let line = if hit.location.start == hit.snippet_start {
        hit.snippet.lines().next()?
    } else {
        hit.opening_lines.first()?
    };
    let mut words = line.split_whitespace();
    match words.next()? {
        "async" if words.next()? == "def" => Some(true),
        "def" => Some(false),
        _ => None,
    }
}

// Match a single cfg atom or its complement. Compound predicates cannot
// be resolved from one atom, and have to retain their retrieval order.
fn cfg_match(line: &str, prose: &str) -> Option<bool> {
    let attr: String = line.split_whitespace().collect();
    let pred = attr.strip_prefix("#[cfg(")?.strip_suffix(")]")?;
    let atom = pred.strip_prefix("not(").and_then(|s| s.strip_suffix(')'));
    let flag = atom.unwrap_or(pred);
    if !super::literal::identifier(flag) {
        return None;
    }
    let mut requested = None;
    for (i, _) in prose.match_indices(flag) {
        let before = &prose[..i];
        let after = &prose[i + flag.len()..];
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if before.ends_with(ident) || after.starts_with(ident) {
            continue;
        }
        let before = before.trim_end();
        let negated = before.ends_with('非')
            || before.ends_with("non-")
            || before
                .split_whitespace()
                .next_back()
                .is_some_and(|w| super::intent::token(w).1 == "neg");
        if requested.is_some_and(|n| n != negated) {
            return None;
        }
        requested = Some(negated);
    }
    requested.map(|negative| negative == atom.is_some())
}

impl Query<'_> {
    pub(super) fn excluded_name(&self, name: &str) -> bool {
        self.rejected.contains(name)
    }

    pub(super) fn resolve(
        &self,
        hits: &mut Vec<Hit>,
        root: &Path,
        checked: &HashMap<String, Option<String>>,
    ) -> anyhow::Result<()> {
        hits.retain(|h| !self.excluded_name(&h.location.name));
        if self.anchor_end.is_some() || !self.source.files.is_empty() {
            return Ok(());
        }
        if !self.intent.incoming()
            && self.requested.len() == 1
            && let Some(i) = hits
                .iter()
                .position(|h| self.requested.contains(&h.location.name))
        {
            hits[..=i].rotate_right(1);
            return Ok(());
        }

        let mode = execution(&self.prose);
        let mut sources = HashMap::new();
        let mut qualities = vec![None; hits.len()];
        for (i, hit) in hits.iter().enumerate() {
            let loc = &hit.location;
            if loc.kind != "function" {
                continue;
            }
            if loc.path.ends_with(".py")
                && let Some(want) = mode
            {
                qualities[i] = python_async(hit).map(|yes| yes == want);
            } else if loc.path.ends_with(".rs")
                && loc.start > 1
                && hits.iter().any(|peer| {
                    peer.location.name == loc.name
                        && peer.location.path == loc.path
                        && peer.location.start != loc.start
                })
                && let Some(Some(hash)) = checked.get(&loc.path)
            {
                if !sources.contains_key(&loc.path) {
                    let src = read(root, &loc.path)?.filter(|s| digest(s) == *hash);
                    sources.insert(loc.path.clone(), src);
                }
                qualities[i] = sources[&loc.path]
                    .as_ref()
                    .and_then(|s| s.lines().nth(loc.start - 2))
                    .and_then(|s| cfg_match(s, &self.raw.to_ascii_lowercase()));
            }
        }
        for i in 0..hits.len() {
            if qualities[i] != Some(false) {
                continue;
            }
            let loc = &hits[i].location;
            let (owner, name) = loc.name.rsplit_once("::").unwrap_or(("", &loc.name));
            if let Some(j) = (i + 1..hits.len()).find(|&j| {
                let peer = &hits[j].location;
                if qualities[j] != Some(true) || peer.path != loc.path {
                    return false;
                }
                let (other, method) = peer.name.rsplit_once("::").unwrap_or(("", &peer.name));
                if loc.path.ends_with(".rs") {
                    return loc.name == peer.name;
                }
                // Python's asynchronous protocol prefixes a sync operation
                // with 'a'. Only compare these within the same receiver.
                name == method
                    || (owner == other
                        && (name.strip_prefix('a') == Some(method)
                            || method.strip_prefix('a') == Some(name)))
            }) {
                hits.swap(i, j);
                qualities.swap(i, j);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_independent_targets_and_ignore_examples() {
        let q = Query::parse(
            "Read `Buffer.flush`, not `Writer.flush`.\n\n```python\nOther.flush()\n```",
        );
        assert_eq!(
            q.requested.into_iter().collect::<Vec<_>>(),
            ["Buffer::flush"]
        );
        assert!(q.rejected.contains("Writer::flush"));
        assert!(!q.retrieval.contains("Writer.flush"));
        let q = Query::parse("查找 Disk.flush，不要 Disk.flush。");
        assert!(q.rejected.is_empty());
        assert!(q.requested.contains("Disk::flush"));
    }

    #[test]
    fn conflicting_modifiers_are_neutral() {
        assert_eq!(execution("Compare async with synchronous dispatch"), None);
        assert_eq!(execution("对比异步和同步行为"), None);
        assert_eq!(
            cfg_match("#[cfg(not(windows))]", "windows and non-windows"),
            None
        );
        assert_eq!(cfg_match("#[cfg(all(unix, test))]", "unix"), None);
        assert_eq!(cfg_match("#[cfg(test)]", "testing"), None);
    }
}
