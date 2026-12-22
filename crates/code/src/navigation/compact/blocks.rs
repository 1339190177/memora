//! Promote compact implementation blocks and state changes with their consumers.
use super::*;

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// Trim, drop comments, and blank string contents so later scans ignore literals.
fn visible(line: &str) -> String {
    let line = line.trim();
    if line.is_empty()
        || line.starts_with("//")
        || line.starts_with('#')
        || line.starts_with("/*")
        || line.starts_with('*')
    {
        return String::new();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '#' || ch == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if matches!(ch, '"' | '\'' | '`') {
            while let Some(c) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == ch {
                    break;
                }
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn keyword(s: &str, kw: &str) -> bool {
    s.strip_prefix(kw)
        .is_some_and(|r| r.is_empty() || !ident(r.as_bytes()[0]))
}

fn binding(s: &str) -> bool {
    [
        "let",
        "const",
        "var",
        "static",
        "type",
        "fn",
        "def",
        "function",
        "class",
        "import",
        "export",
        "from",
        "struct",
        "enum",
        "impl",
        "trait",
        "interface",
        "pub",
        "async",
    ]
    .iter()
    .any(|k| keyword(s, k))
}

fn assignment(s: &str) -> bool {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = i.checked_sub(1).map(|j| b[j]).unwrap_or(0);
                let next = b.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

fn receiver_call(s: &str) -> bool {
    s.match_indices('.').any(|(i, _)| {
        let tail = &s[i + 1..];
        tail.split_once('(')
            .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(ident))
    })
}

// Receiver calls replace the old FIFO name list and execution-verb table.
// Queue pops, appends and similar updates still count as mutations, without
// treating every parenthesized identifier as an effect.
fn mutation(s: &str) -> bool {
    !s.is_empty()
        && !binding(s)
        && (assignment(s) || (receiver_call(s) && !s.starts_with('.') && !s.contains(' ')))
}

fn cleanup(s: &str) -> bool {
    s.starts_with("drop(") || s.starts_with("del ") || s.contains(".clear(")
}

fn guard(s: &str) -> bool {
    ["if", "while", "for"].iter().any(|k| {
        s.strip_prefix(k).is_some_and(|r| {
            r.starts_with(' ') || r.starts_with('(') || r.starts_with(':') || r.starts_with('{')
        })
    })
}

fn named_call(s: &str) -> bool {
    s.match_indices('(').any(|(i, _)| {
        let word = s[..i]
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        matches!(
            word.split('_').next(),
            Some("notify" | "wake" | "emit" | "send" | "dispatch" | "schedule" | "spawn")
        )
    })
}

fn effect(s: &str) -> bool {
    keyword(s, "return")
        || keyword(s, "yield")
        || (receiver_call(s) && assignment(s) && !binding(s))
        || named_call(s)
}

// Zero-based, inclusive. Do not chase a match into another scope or across an
// intervening operation. A guard can wrap the effect or exit early.
fn linked_end(lines: &[String], anchor: usize) -> usize {
    let Some(line) = lines.get(anchor) else {
        return anchor;
    };
    if !mutation(&visible(line)) {
        return anchor;
    }
    let indent = |s: &str| s.len() - s.trim_start().len();
    let base = indent(line);
    let mut in_guard = false;
    for (i, line) in lines.iter().enumerate().skip(anchor + 1).take(5) {
        let c = visible(line);
        if c.is_empty() {
            continue;
        }
        if indent(line) < base || (indent(line) > base && !in_guard) {
            break;
        }
        if in_guard && (c == "}" || c == "};") {
            in_guard = false;
            continue;
        }
        // A call used as the final expression of a braced block returns its
        // value without a return keyword. Check the boundary, not the callee.
        let tail = c.ends_with(')')
            && c.contains('(')
            && lines.get(i + 1).is_some_and(|next| {
                next.trim_start().starts_with('}') && indent(next) < indent(line)
            });
        if tail || effect(&c) || (in_guard && receiver_call(&c)) {
            return i;
        }
        if cleanup(&c) || mutation(&c) {
            continue;
        }
        if guard(&c) {
            in_guard = true;
            continue;
        }
        break;
    }
    anchor
}

impl Plan {
    pub(super) fn blocks(&mut self, query: &str) {
        let q = query.to_ascii_lowercase();
        let terms = supplement::words(&q);
        let tests = supplement::wants_tests(&q) || q.contains("assert");
        let mut effects = HashMap::new();
        for item in &mut self.items {
            let file = &self.files[item.file];
            let lines = &file.lines;
            let test = supplement::test_file(&file.path);
            if !tests && test {
                item.score -= 45.;
            }
            if !TrackedTree::supports(Path::new(&file.path)) && item.origin != Origin::Explicit {
                item.score -= 28.;
            }
            let named = terms.contains(&item.symbol.to_ascii_lowercase());
            let len = item.end - item.start + 1;
            if item.origin == Origin::Search && (3..=40).contains(&len) && item.score >= 60. {
                item.score += if named { 32. } else { 18. };
            }
            if item.origin == Origin::Search && named && !test {
                item.score += 12.;
            }
            if len != 1 {
                continue;
            }
            let n = item.start - 1;
            let linked = *effects
                .entry((item.file, n))
                .or_insert_with(|| linked_end(lines, n));
            let (start, end) = if linked > n {
                item.score += 22.;
                (n, linked)
            } else if item.origin == Origin::Companion
                && item.score >= 90.
                && item.score < 160.
                && !matches!(item.role, Role::Test)
            {
                // A short explanation can separate a guard from the first
                // executable line. Keep that line in the same evidence block.
                let next = if lines[n].trim_start().starts_with("if ") {
                    lines[n + 1..]
                        .iter()
                        .take(7)
                        .position(|s| !visible(s).is_empty())
                        .unwrap_or(0)
                } else {
                    0
                };
                (n.saturating_sub(1), (n + 1 + next).min(lines.len() - 1))
            } else {
                continue;
            };
            let body = &lines[start..=end];
            let cost = body.iter().map(|s| 1 + s.len() / 3).sum();
            if cost <= 180 {
                item.start = start + 1;
                item.end = end + 1;
                item.cost = cost;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::linked_end;
    fn end(src: &str) -> usize {
        linked_end(&src.lines().map(str::to_owned).collect::<Vec<_>>(), 0)
    }
    #[test]
    fn links_state_to_effect_across_cleanup_and_guard() {
        assert_eq!(
            end("node.done = true;\nnode.items = vec![];\ndrop(node);\nwaiters.notify_all();"),
            3
        );
        assert_eq!(
            end("self.queue = []\nwhile pending:\n    cb = pending.pop(0)"),
            2
        );
        assert_eq!(end("x.active = true\nif (x.ready) {\n  dispatch(x)\n}"), 2);
        assert_eq!(end("ready = True  # armed\n# wake path\nnotify()"), 2);
        assert_eq!(end("q.push(x);\nitems.clear();\ndrop(guard);\nsend(q);"), 3);
        assert_eq!(end("self.buf = []\njob = self.pending.popleft()"), 1);
        assert_eq!(end("head = 0;\nitem = queue.shift();"), 1);
        assert_eq!(end("done = true;\nif ready { wake(); }"), 1);
        assert_eq!(end("self.n = 1\nfor cb in pending:\n    cb.run_once()"), 2);
        assert_eq!(end("items.append(x)\nnotify()"), 1);
        assert_eq!(end("queue.push(x);\nsend(queue);"), 1);
    }
    #[test]
    fn links_an_unnamed_tail_expression() {
        assert_eq!(end("    state.slot = next;\n    wrap(state)\n}"), 1);
        assert_eq!(end("    state.slot = next;\n    wrap(state);\n}"), 0);
    }

    #[test]
    fn respects_scope_distance_and_local_bindings() {
        assert_eq!(end("    obj.ready = true\nnotify()"), 0);
        assert_eq!(end("let val = self.get();\nreturn val;"), 0);
        assert_eq!(end("q.push(x);\nlog_metrics();\nnotify();"), 0);
        assert_eq!(end("q.push(x);\n//1\n//2\n//3\n//4\nsend();"), 5);
        assert_eq!(end("q.push(x);\n//1\n//2\n//3\n//4\n//5\nsend();"), 0);
        assert_eq!(end("const ready = true;\nnotify();"), 0);
        assert_eq!(end("var ready = true;\nnotify();"), 0);
        assert_eq!(end("x == ready\nnotify();"), 0);
        assert_eq!(end("x === ready\nnotify();"), 0);
        assert_eq!(end("x != ready\nnotify();"), 0);
        assert_eq!(end("x <= n\nnotify();"), 0);
        assert_eq!(end("log(\"ready = true\")\nnotify();"), 0);
        assert_eq!(end("ready = true\nlog(\"notify()\")"), 0);
        assert_eq!(end("ready = true\n    notify();"), 0);
        assert_eq!(end("ready = true\nnotification();"), 0);
        assert_eq!(end("ready = true\ndispatcher();"), 0);
        assert_eq!(end("ready = true\nreturn_code();"), 0);
        assert_eq!(end("ready = true\nscheduler();"), 0);
        assert_eq!(end("ready = true\nspawned();"), 0);
        assert_eq!(end("ready = true\nwakeup();"), 0);
        assert_eq!(end("foo(bar = 1)\nnotify();"), 0);
        assert_eq!(end("function f(a = 1) {\nnotify();"), 0);
    }
}
