//! A separate, opt-in projection over the same verified working-tree search.
//! Only the final serialized page is authoritative for either budget.
use super::*;
use std::{collections::BTreeSet, sync::LazyLock};
mod candidates;
mod graph;

static BPE: LazyLock<Option<tiktoken_rs::CoreBPE>> =
    LazyLock::new(|| tiktoken_rs::cl100k_base().ok());

pub fn fingerprint(path: &str, n: usize, line: &str) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(blake3::hash(path.as_bytes()).as_bytes());
    h.update(&n.to_le_bytes());
    h.update(line.as_bytes());
    h.finalize()
}

pub struct Budget {
    tokens: Option<usize>,
    bytes: Option<usize>,
}
impl Budget {
    pub fn new(tokens: Option<usize>, bytes: Option<usize>) -> Result<Self> {
        ensure!(
            tokens.is_none_or(|t| (128..=32768).contains(&t))
                && bytes.is_none_or(|b| (512..=65536).contains(&b)),
            "expected budget_tokens 128..32768 and budget_bytes 512..65536"
        );
        Ok(Self {
            tokens,
            bytes: bytes.or_else(|| tokens.is_none().then_some(8192)),
        })
    }
    fn fits(&self, page: &Compact) -> Result<bool> {
        let s = serde_json::to_string(page)?;
        Ok(self.bytes.is_none_or(|max| s.len() <= max)
            && self.tokens.is_none_or(|max| {
                BPE.as_ref()
                    .map_or(s.len(), |enc| enc.encode_ordinary(&s).len())
                    <= max
            }))
    }
}

#[derive(Serialize)]
pub struct Compact {
    pub entries: Vec<FileRanges>,
    semantic: bool,
    offline: bool,
    tokenizer: &'static str,
}
#[derive(Serialize)]
pub struct FileRanges {
    pub path: String,
    pub ranges: Vec<Span>,
}
#[derive(Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub handle: String,
}

struct File {
    path: String,
    hash: String,
    lines: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Definition,
    Use,
    Write,
    Read,
    Test,
    Call,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Search,
    Companion,
    Graph,
    Supplement,
    Explicit,
}
struct Evidence {
    file: usize,
    start: usize,
    end: usize,
    symbol: String,
    role: Role,
    origin: Origin,
    confidence: f32,
    score: f32,
    cost: usize,
}

struct Plan {
    project: String,
    files: Vec<File>,
    items: Vec<Evidence>,
    limit: usize,
    semantic: bool,
    offline: bool,
}

impl Plan {
    fn file(
        &mut self,
        allowed: &HashSet<String>,
        path: &str,
        expected: Option<&str>,
    ) -> Result<Option<usize>> {
        if !allowed.contains(path) || path.len() > 512 {
            return Ok(None);
        }
        if let Some(i) = self.files.iter().position(|f| f.path == path) {
            return Ok(expected
                .is_none_or(|h| self.files[i].hash == h)
                .then_some(i));
        }
        if self.files.len() >= 64 {
            return Ok(None);
        }
        let Some(src) = read(Path::new(&self.project), path)? else {
            return Ok(None);
        };
        let hash = digest(&src);
        if expected.is_some_and(|h| h != hash)
            || !admissible(path, &src)
            || src.lines().any(memora_storage::sensitive)
        {
            return Ok(None);
        }
        let i = self.files.len();
        self.files.push(File {
            path: path.to_owned(),
            hash,
            lines: src.lines().map(str::to_owned).collect(),
        });
        Ok(Some(i))
    }

    fn render(&self, order: &[(usize, usize)]) -> Result<Compact> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for &(i, _) in order {
            if !seen.insert(i) {
                continue;
            }
            let file = &self.files[i];
            let mut ranges = Vec::new();
            let mut numbers = order
                .iter()
                .filter_map(|&(j, n)| (i == j).then_some(n))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .peekable();
            while let Some(start) = numbers.next() {
                let mut end = start;
                while numbers.next_if_eq(&(end + 1)).is_some() {
                    end += 1
                }
                let text = file.lines[start - 1..end].join("\n");
                let handle = blake3::hash(&serde_json::to_vec(&(
                    &self.project,
                    &file.path,
                    &file.hash,
                    start,
                    end,
                ))?)
                .to_hex()[..32]
                    .to_owned();
                ranges.push(Span {
                    start,
                    end,
                    text,
                    handle,
                });
            }
            entries.push(FileRanges {
                path: file.path.clone(),
                ranges,
            });
        }
        Ok(Compact {
            entries,
            semantic: self.semantic,
            offline: self.offline,
            tokenizer: if BPE.is_some() {
                "cl100k_base"
            } else {
                "utf8_bytes_upper_bound"
            },
        })
    }

    fn order(&self) -> Vec<(usize, usize)> {
        let mut ranked = self.items.iter().collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut lines = HashSet::new();
        let mut files = HashSet::new();
        let mut order = vec![];
        for item in ranked {
            if files.len() == self.limit && !files.contains(&item.file) {
                continue;
            }
            files.insert(item.file);
            for n in item.start..=item.end {
                if lines.insert((item.file, n)) {
                    order.push((item.file, n))
                }
            }
        }
        order
    }

    fn page(&self, budget: Budget) -> Result<Compact> {
        let order = self.order();
        let mut low = 0;
        let mut high = order.len().min(4096);
        // Adjacent spans sometimes merge and decrease cost. Never return an
        // unmeasured estimate, even at a non-monotone merge boundary.
        let mut best = self.render(&[])?;
        ensure!(budget.fits(&best)?, "budget too small for context metadata");
        while low < high {
            let mid = (low + high).div_ceil(2);
            let page = self.render(&order[..mid])?;
            if page.entries.iter().map(|e| e.ranges.len()).sum::<usize>() <= 256
                && budget.fits(&page)?
            {
                best = page;
                low = mid;
            } else {
                high = mid - 1
            }
        }
        Ok(best)
    }
}

impl NavigationSession {
    pub fn compact(
        &mut self,
        mut index: CodeIndex<'_>,
        query: &str,
        o: NavigationOptions,
        budget: Budget,
    ) -> Result<Compact> {
        let q = query.trim();
        ensure!(
            (1..=24).contains(&o.limit)
                && !q.is_empty()
                && q.len() <= 4096
                && !memora_storage::sensitive(q),
            "invalid limit or sensitive query"
        );
        let allowed = visible(index.project)?;
        index.evidence_pool = true;
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let mut result = index.search(q, 32, o.semantic, &[])?;
            result.prefer_source(q);
            Some(result)
        } else {
            None
        };
        let mut plan = Plan {
            project: index.project.into(),
            files: vec![],
            items: vec![],
            limit: o.limit,
            semantic: result.as_ref().is_some_and(|r| r.semantic),
            offline: result.as_ref().is_some_and(|r| r.offline),
        };
        plan.collect(&index, q, &allowed, result.as_ref(), o.supplement)?;
        let page = plan.page(budget)?;
        for entry in &page.entries {
            let file = plan.files.iter().find(|f| f.path == entry.path).unwrap();
            for range in &entry.ranges {
                self.issued.push_back(Locator {
                    handle: range.handle.clone(),
                    project: plan.project.clone(),
                    path: entry.path.clone(),
                    hash: file.hash.clone(),
                    start: range.start,
                    end: range.end,
                });
            }
        }
        while self.issued.len() > 256 {
            self.issued.pop_front();
        }
        Ok(page)
    }
}
