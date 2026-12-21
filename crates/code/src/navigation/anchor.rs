//! Match untrusted PR additions to complete, unique ranges in the live tree.
use super::*;

fn locate(src: &str, text: &str) -> Option<(usize, usize)> {
    let needle: Vec<_> = text.lines().collect();
    if !(2..=80).contains(&needle.len()) || text.trim().len() < 24 {
        return None;
    }
    let lines: Vec<_> = src.lines().collect();
    let mut found = lines
        .windows(needle.len())
        .enumerate()
        .filter(|(_, w)| *w == needle);
    let start = found.next()?.0 + 1;
    found
        .next()
        .is_none()
        .then_some((start, start + needle.len() - 1))
}

impl Entry {
    pub fn category(&self) -> &'static str {
        category(&self.path)
    }
}

impl NavigationSession {
    /// Only return exact current text, never the supplied patch. Use the same
    /// visibility gate and expiring locators as ordinary code navigation.
    pub fn match_additions(
        &mut self,
        index: &CodeIndex<'_>,
        head: Option<&str>,
        additions: &[(String, String)],
    ) -> Result<Vec<Entry>> {
        ensure!(additions.len() <= 32, "too many additions");
        let allowed = visible(index.project)?;
        let mut hits = vec![];
        for (path, text) in additions {
            if text.len() > 8192 || !allowed.contains(path) {
                continue;
            }
            let Some(src) = read(Path::new(index.project), path)? else {
                continue;
            };
            if !admissible(path, &src) {
                continue;
            }
            let Some((start, end)) = locate(&src, text) else {
                continue;
            };
            let nonce: i64 = index.db.query_row("SELECT random()", [], |r| r.get(0))?;
            let handle = format!("add-{:016x}", nonce as u64);
            self.issued.push_back(Locator {
                head: head.map(str::to_owned),
                handle: handle.clone(),
                project: index.project.to_owned(),
                path: path.clone(),
                hash: digest(&src),
                start,
                end,
            });
            hits.push(Entry {
                path: path.clone(),
                start,
                end,
                handle,
                via: "addition".into(),
                outline: vec![],
                excerpt: section(&src, start, end),
                excerpt_truncated: false,
            });
        }
        while self.issued.len() > 256 {
            self.issued.pop_front();
        }
        verify_head(index.project, head)?;
        Ok(hits)
    }
}
#[test]
fn anchor_requires_a_unique_complete_block() {
    let block = "fn transfer() {\n    perform_transfer();\n}";
    assert_eq!(locate(&format!("// header\n{block}"), block), Some((2, 4)));
    assert_eq!(locate(&format!("{block}\n{block}"), block), None);
    assert_eq!(locate(&format!("pub {block}"), block), None);
}
