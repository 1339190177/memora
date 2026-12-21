//! Bounded source clues for prose tasks. They affect navigation only, never
//! the graph or the verification status of a call.
use super::*;

fn contains_word(text: &str, key: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| word == key)
}

fn identifier(s: &str) -> bool {
    (3..=80).contains(&s.len()) && s.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
}

fn clues(q: &str) -> Vec<&str> {
    if !q.chars().any(|c| ('一'..='鿿').contains(&c)) {
        return vec![];
    }
    let tokens = q.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '/');
    for s in tokens.clone() {
        if let Some((a, b)) = s.split_once('/')
            && !b.contains('/')
            && identifier(a)
            && identifier(b)
            && a != b
        {
            return vec![a, b];
        }
    }
    tokens
        .filter(|s| {
            identifier(s)
                && !s.contains('/')
                && (s.contains('_')
                    || s.as_bytes()
                        .windows(2)
                        .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase()))
        })
        .take(1)
        .collect()
}

pub(super) fn identifiers(
    index: &CodeIndex<'_>,
    q: &str,
    out: &mut Vec<(usize, Candidate)>,
) -> Result<()> {
    let keys = clues(q);
    if keys.is_empty() {
        return Ok(());
    }
    let expression = keys
        .iter()
        .map(|s| format!("body:\"{}\"", crate::search::terms(s).trim()))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut find = index.db.prepare_cached(
        "SELECT f.path,f.digest,c.first_line,c.last_line FROM code_chunk c
         JOIN code_symbol s ON s.id=c.symbol JOIN code_file f ON f.id=s.file
         WHERE c.id=?1 AND f.project=?2 AND s.kind='function' AND s.is_test=0",
    )?;
    let mut matches = vec![];
    for row in index
        .passage_rows(index.document_lookup()?, &expression, true)?
        .into_iter()
        .take(48)
    {
        let Some(body) = row.body else { continue };
        if !keys.iter().all(|key| contains_word(&body, key)) {
            continue;
        }
        let mut rows = find.query(params![row.chunk, index.project])?;
        let Some(r) = rows.next()? else { continue };
        let path: String = r.get(0)?;
        if !test_file(&path) {
            let guarded = body.lines().any(|l| {
                let l = l.trim_start();
                (l.starts_with("if ") || l.starts_with("if(") || l.starts_with("match "))
                    && keys.iter().all(|key| contains_word(l, key))
            });
            matches.push((
                if guarded { 13 } else { 12 },
                Candidate {
                    path,
                    hash: Some(r.get(1)?),
                    start: r.get::<_, i64>(2)? as usize,
                    end: r.get::<_, i64>(3)? as usize,
                    via: "identifier_passage".into(),
                },
            ));
        }
    }
    matches.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut seen = HashSet::new();
    out.extend(
        matches
            .into_iter()
            .filter(|(_, c)| seen.insert(c.path.clone()))
            .take(3),
    );
    Ok(())
}

// Look for modules behind qualified accesses. A matching file stem alone
// is insufficient: require the member to occur in the candidate source.
fn accesses(q: &str) -> Vec<(&str, &str)> {
    let mut found = vec![];
    for word in q.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.') {
        if let Some((owner, member)) = word.trim_matches('.').rsplit_once('.')
            && identifier(owner)
            && !owner.contains('.')
            && identifier(member)
            && (member.contains('_') || member.chars().any(char::is_uppercase))
            && !found.contains(&(owner, member))
        {
            found.push((owner, member));
            if found.len() == 4 {
                break;
            }
        }
    }
    found
}

// A dynamically installed method can live outside the static call graph.
// Only try siblings when the queried operation ends in a method called
// by the leading index module. Never infer a resolved edge from this.
struct Peer<'a> {
    entry: &'a Path,
    folder: &'a Path,
    method: String,
}
impl<'a> Peer<'a> {
    fn find(index: &CodeIndex<'_>, title: &str, pool: &'a [Candidate]) -> Result<Option<Self>> {
        let Some(first) = pool.first() else {
            return Ok(None);
        };
        let entry = Path::new(&first.path);
        let Some(folder) = entry.parent().filter(|p| p.parent().is_some()) else {
            return Ok(None);
        };
        if !matches!(
            entry.file_name().and_then(|n| n.to_str()),
            Some("index.js" | "index.ts")
        ) || !title.contains('(')
        {
            return Ok(None);
        }
        let Some(src) = read(Path::new(index.project), &first.path)? else {
            return Ok(None);
        };
        if first.hash.as_ref() != Some(&digest(&src)) || !admissible(&first.path, &src) {
            return Ok(None);
        }
        for (n, _) in title.match_indices('(').take(8) {
            let operation = title[..n]
                .rsplit(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or_default();
            if let Some(method) = crate::search::terms(operation)
                .split_whitespace()
                .next_back()
                && method.len() >= 4
                && method.len() < operation.len()
                && src.contains(&format!(".{method}("))
            {
                return Ok(Some(Self {
                    entry,
                    folder,
                    method: method.to_owned(),
                }));
            }
        }
        Ok(None)
    }
}

// Register hints before the shared 32-file scan. Every candidate must
// also match the hinted member in its current, admissible source.
pub(super) struct Members<'a> {
    accesses: Vec<(&'a str, &'a str)>,
    peer: Option<Peer<'a>>,
}

impl<'a> Members<'a> {
    pub(super) fn new(index: &CodeIndex<'_>, q: &'a str, pool: &'a [Candidate]) -> Result<Self> {
        Ok(Self {
            accesses: accesses(q),
            peer: Peer::find(index, q.lines().next().unwrap_or_default(), pool)?,
        })
    }

    pub(super) fn role(&self, p: &Path) -> Option<&'static str> {
        if let Some(peer) = &self.peer
            && p.file_name() == peer.entry.file_name()
            && p != peer.entry
            && let Some(folder) = p.parent()
            && folder.parent() == peer.folder.parent()
            && folder
                .file_name()?
                .to_str()?
                .to_ascii_lowercase()
                .ends_with(&peer.method)
        {
            return Some("sibling_method");
        }
        if !self.accesses.is_empty()
            && self
                .accesses
                .iter()
                .any(|&(owner, _)| p.file_stem() == Some(owner.as_ref()))
            && TrackedTree::supports(p)
            && !tree::text_file(p)
            && !test_file(p.to_str()?)
        {
            return Some("member_source");
        }
        None
    }

    pub(super) fn locate(&self, role: &str, p: &Path, src: &str) -> Option<(usize, usize)> {
        if role == "sibling_method" {
            let peer = self.peer.as_ref()?;
            let field = format!(".{}", peer.method);
            let n = src.lines().position(|l| {
                l.split_once(&field).is_some_and(|(_, tail)| {
                    tail.trim_start()
                        .strip_prefix('=')
                        .is_some_and(|v| !v.starts_with(['=', '>']))
                })
            })?;
            // Prefer related module families when several plugins install
            // the same method. Don't use the directory as proof of a call.
            let shared = peer
                .folder
                .file_name()?
                .to_str()?
                .chars()
                .zip(p.parent()?.file_name()?.to_str()?.chars())
                .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                .count();
            return Some((n, if shared >= 4 { 11 } else { 10 }));
        }
        let members = self
            .accesses
            .iter()
            .filter(|&&(owner, _)| p.file_stem() == Some(owner.as_ref()));
        src.lines()
            .position(|l| members.clone().any(|&(_, field)| contains_word(l, field)))
            .map(|n| (n, 11))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_language_terms_are_exact_and_bounded() {
        assert_eq!(clues("何时抛出 RevisionConflict？"), ["RevisionConflict"]);
        assert_eq!(
            clues("处理 Delete/Backspace 的条件"),
            ["Delete", "Backspace"]
        );
        assert!(clues("如何处理普通输入").is_empty());
        assert!(clues("where is onChange").is_empty());
        assert!(!contains_word("use_new_setting", "new_setting"));
        assert!(contains_word("if !new_setting {", "new_setting"));
    }

    #[test]
    fn member_requires_the_module_and_a_complete_word() {
        let hints = Members {
            accesses: accesses("check config.max_bytes"),
            peer: None,
        };
        let path = Path::new("lib/config.py");
        assert_eq!(hints.role(path), Some("member_source"));
        assert_eq!(hints.role(Path::new("lib/other.py")), None);
        assert_eq!(
            hints.locate("member_source", path, "max_bytes_extra=2\nmax_bytes=3"),
            Some((1, 11))
        );
    }

    #[test]
    fn sibling_assignments_stay_in_the_module_family() {
        let hints = Members {
            accesses: vec![],
            peer: Some(Peer {
                entry: Path::new("extensions/tableData/index.js"),
                folder: Path::new("extensions/tableData"),
                method: "render".into(),
            }),
        };
        let p = Path::new("extensions/tableRender/index.js");
        assert_eq!(hints.role(p), Some("sibling_method"));
        assert_eq!(hints.role(Path::new("other/tableRender/index.js")), None);
        assert!(
            hints
                .locate("sibling_method", p, "if (proto.render === other) {}")
                .is_none()
        );
        assert_eq!(
            hints.locate("sibling_method", p, "proto.render=draw"),
            Some((0, 11))
        );
    }
}
