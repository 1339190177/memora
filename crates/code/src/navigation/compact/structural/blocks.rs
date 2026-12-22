//! Structural boundaries are 1-based and inclusive, like the wire format.
//! Store only offsets and costs. A cache hit still requires fresh verified bytes.
use super::*;
use std::sync::{Arc, Mutex};
use tree_sitter::{Node, Parser};

pub(super) const TARGET: usize = 72;
type Span = (usize, usize);
pub(in crate::navigation) struct Layout {
    pub(super) statements: Vec<statements::Statement>,
    pub(super) chunks: Vec<Span>,
    pub(super) links: Vec<(usize, usize)>,
    pub(super) prefix: Vec<usize>,
    pub(super) comments: Vec<bool>,
}
#[derive(Default)]
pub(in crate::navigation) struct Layouts(Mutex<VecDeque<(String, String, Arc<Layout>)>>);

impl Layouts {
    pub(super) fn get(&self, f: &File) -> Arc<Layout> {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = cache
            .iter()
            .position(|(p, h, _)| p == &f.path && h == &f.hash)
        {
            let entry = cache.remove(i).unwrap();
            let layout = entry.2.clone();
            cache.push_front(entry);
            return layout;
        }
        let layout = Arc::new(Layout::new(f));
        cache.push_front((f.path.clone(), f.hash.clone(), layout.clone()));
        let mut units = 0;
        cache.retain(|(_, _, l)| {
            units += 4 * l.statements.len() + l.prefix.len() + 2 * (l.chunks.len() + l.links.len());
            units <= 512 * 1024
        });
        cache.truncate(64);
        layout
    }
}

impl Layout {
    fn new(f: &File) -> Self {
        let mut out = Self {
            statements: vec![],
            chunks: vec![],
            links: vec![],
            prefix: vec![0],
            comments: vec![false; f.lines.len()],
        };
        for line in &f.lines {
            // Lines above the excerpt limit cannot be emitted. Treat them as
            // standalone overflow instead of running BPE on minified files.
            let cost = if line.len() > 2048 {
                TARGET
            } else {
                token_count(line)
            };
            out.prefix.push(out.prefix.last().unwrap() + 1 + cost);
        }
        let src = f.lines.join("\n");
        let mut parser = Parser::new();
        if let Some(lang) = crate::parse::grammar(Path::new(&f.path))
            && parser.set_language(&lang).is_ok()
            && let Some(tree) = parser.parse(&src, None)
        {
            let root = tree.root_node();
            let mut nodes = vec![(root, 0)];
            while let Some((n, parent)) = nodes.pop() {
                let owner = if crate::parse::function_boundary(n) {
                    n.start_position().row + 1
                } else {
                    parent
                };
                if owner != 0
                    && let Some(stmt) = statements::Statement::read(n, owner)
                {
                    out.statements.push(stmt);
                }
                if n.kind().contains("comment") {
                    let a = n.start_position().row;
                    let pos = n.end_position();
                    let b = pos.row.saturating_sub(usize::from(pos.column == 0));
                    if a <= b
                        && b < f.lines.len()
                        && f.lines[a]
                            .get(..n.start_position().column)
                            .is_some_and(|s| s.trim().is_empty())
                        && (pos.column == 0
                            || f.lines[b]
                                .get(pos.column..)
                                .is_some_and(|s| s.trim().is_empty()))
                    {
                        out.comments[a..=b].fill(true);
                    }
                } else {
                    nodes.extend(n.named_children(&mut n.walk()).map(|c| (c, owner)));
                }
            }
            out.statements.sort_by_key(|s| s.start);
            out.split(root, 1, f.lines.len(), 0);
            out.links = flow::dependencies(root, &src);
        } else {
            out.fallback(1, f.lines.len());
        }
        out
    }

    pub(super) fn cost(&self, start: usize, end: usize) -> usize {
        self.prefix[end] - self.prefix[start - 1]
    }

    fn fallback(&mut self, mut start: usize, end: usize) {
        while start <= end {
            let cap = self.prefix[start - 1] + TARGET;
            let stop = self.prefix[start..=end]
                .partition_point(|&v| v <= cap)
                .max(1)
                + start
                - 1;
            self.chunks.push((start, stop));
            start = stop + 1;
        }
    }

    // Only sibling statements share a block. Keep declarations, oversized
    // children and recovery nodes separate. Never duplicate a shared line.
    fn split(&mut self, node: Node<'_>, start: usize, end: usize, depth: usize) {
        if start > end {
            return;
        }
        if depth >= 64 || node.is_error() || start == end {
            self.fallback(start, end);
            return;
        }
        let mut cursor = node.walk();
        let mut first = start;
        let mut next = start;
        for child in node.named_children(&mut cursor) {
            let a = (child.start_position().row + 1).max(next);
            let pos = child.end_position();
            let b = (pos.row + usize::from(pos.column > 0)).min(end);
            if a > b {
                continue;
            }
            let separate = crate::parse::function_boundary(child)
                || child.is_extra()
                || child.is_error()
                || self.cost(a, b) > TARGET;
            if separate || self.cost(first, b) > TARGET {
                self.fallback(first, next - 1);
                first = next;
            }
            if separate {
                self.fallback(first, a - 1);
                if self.cost(a, b) > TARGET || child.has_error() {
                    self.split(child, a, b, depth + 1);
                } else {
                    self.chunks.push((a, b));
                }
                first = b + 1;
            }
            next = b + 1;
        }
        self.fallback(first, end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout(text: &str, path: &str) -> Layout {
        Layout::new(&File {
            path: path.into(),
            hash: String::new(),
            lines: text.lines().map(str::to_owned).collect(),
        })
    }
    #[test]
    fn excludes_comment_only_lines_even_when_node_includes_newline() {
        let l = layout(
            "/// description\n/// next\nfn test() { work(); } // inline",
            "a.rs",
        );
        assert_eq!(l.comments, [true, true, false]);
    }
    #[test]
    fn cache_rechecks_the_digest_and_isolates_oversized_lines() {
        let cache = Layouts::default();
        let mut file = File {
            path: "x.txt".into(),
            hash: "old".into(),
            lines: vec!["first".into()],
        };
        let first = cache.get(&file);
        assert!(Arc::ptr_eq(&first, &cache.get(&file)));
        file.hash = "new".into();
        file.lines.extend(["x".repeat(2049), "last".into()]);
        assert_eq!(cache.get(&file).chunks, [(1, 1), (2, 2), (3, 3)]);
    }
    #[test]
    fn preserves_siblings_and_does_not_merge_functions() {
        let l = layout("fn a() {\n  x();\n  y();\n}\nfn b() {}", "a.rs");
        assert_eq!(l.chunks, [(1, 4), (5, 5)]);
    }
    #[test]
    fn split_large_and_recover_without_dropped_or_duplicate_lines() {
        for path in ["x.py", "x.unknown"] {
            let body = format!(
                "def f(x):\n{}    return x\ndef broken(\n",
                "    consume(x)\n".repeat(90)
            );
            let l = layout(&body, path);
            assert!(l.chunks.len() > 2);
            let lines: Vec<_> = l
                .chunks
                .iter()
                .flat_map(|&(a, b)| {
                    assert!(l.cost(a, b) <= TARGET);
                    a..=b
                })
                .collect();
            assert_eq!(lines, (1..=body.lines().count()).collect::<Vec<_>>());
        }
    }
}
