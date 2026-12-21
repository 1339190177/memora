//! Parse on the detail worker. Only the theme mapping runs during GPUI paint.
use super::*;
use gpui_kit::{HighlightStyle, StyledText};
use std::ops::Range;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

const CAPTURES: &[&str] = &[
    "keyword",
    "operator",
    "function",
    "method",
    "constructor",
    "type",
    "attribute",
    "string",
    "escape",
    "number",
    "constant",
    "boolean",
    "comment",
    "property",
    "variable.parameter",
    "tag",
    "label",
    "module",
    "punctuation",
];

fn color(name: &str, dark: bool) -> gpui_kit::Hsla {
    let (light, night) = match name {
        "parameter" | "variable.parameter" => (0x975000, 0xfac681),
        "variable" => (0x234363, 0xc9def3),
        "property" | "event" => (0x954368, 0xf1a5c8),
        "typeParameter" | "lifetime" => (0x7352a1, 0xcdb0fa),
        "class" | "enum" | "interface" | "struct" | "builtinType" | "namespace" => {
            (0x006b76, 0x65d7d3)
        }
        "macro" | "decorator" | "modifier" | "selfKeyword" => (0x8735aa, 0xdca3fa),
        "enumMember" => (0xa44b0e, 0xffbc81),
        "keyword" | "operator" => (0x8735aa, 0xdca3fa),
        "function" | "method" => (0x175eb2, 0x82bcff),
        "constructor" | "type" | "module" => (0x006b76, 0x65d7d3),
        "string" => (0x197044, 0x9cd594),
        "number" | "constant" | "boolean" | "escape" => (0xa44b0e, 0xffbc81),
        "comment" => (0x607486, 0x899fb6),
        "punctuation" => (0x566579, 0xb0bfd0),
        _ => (0xa62c59, 0xf399af),
    };
    gpui_kit::rgb(if dark { night } else { light }).into()
}

#[derive(Default, Clone)]
pub(super) struct Preview {
    first: usize,
    raw: String,
    status: String,
    semantic: Vec<(Range<usize>, Meaning)>,
    pub(super) text: String,
    gutter: String,
    spans: Vec<(Range<usize>, &'static str)>,
    truncated: bool,
}

#[derive(Clone)]
struct Meaning {
    kind: String,
    declaration: bool,
    mutable: bool,
    deprecated: bool,
    is_static: bool,
}
impl Meaning {
    fn style(&self, dark: bool) -> HighlightStyle {
        HighlightStyle {
            color: Some(color(&self.kind, dark)),
            font_weight: self.declaration.then_some(gpui_kit::FontWeight::SEMIBOLD),
            font_style: self.is_static.then_some(gpui_kit::FontStyle::Italic),
            underline: self.mutable.then_some(gpui_kit::UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: self.deprecated.then_some(gpui_kit::StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..Default::default()
        }
    }
}

fn config(path: &str) -> Option<Arc<HighlightConfiguration>> {
    // Compile once per grammar/query combination. JSX shares a grammar with JS
    // but has additional captures, so the language alone is not a cache key.
    type Configs = HashMap<(tree_sitter::Language, bool), Arc<HighlightConfiguration>>;
    static CACHE: std::sync::LazyLock<Mutex<Configs>> = std::sync::LazyLock::new(Default::default);
    let (language, rules) = memora_code::highlight_rules(path.as_ref())?;
    let mut cache = CACHE.lock().ok()?;
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let key = (language.clone(), matches!(ext.as_str(), "jsx" | "tsx"));
    if let Some(config) = cache.get(&key) {
        return Some(config.clone());
    }
    let mut config = HighlightConfiguration::new(language, ext, &rules, "", "").ok()?;
    config.configure(CAPTURES);
    let config = Arc::new(config);
    cache.insert(key, config.clone());
    Some(config)
}

impl Preview {
    pub(super) fn message(text: &str) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
    pub(super) fn new(path: &str, blob: &str, start: usize, end: usize) -> Self {
        let first = start.max(1);
        let mut body = String::new();
        let mut numbers = Vec::new();
        let mut truncated = end.saturating_sub(first) >= 120;
        for (i, line) in blob
            .lines()
            .enumerate()
            .skip(first - 1)
            .take((end.saturating_sub(first) + 1).min(120))
        {
            if !numbers.is_empty() {
                body.push('\n')
            }
            numbers.push((i + 1).to_string());
            let mut chars = line.chars();
            body.extend(chars.by_ref().take(300));
            truncated |= chars.next().is_some();
        }
        let mut preview = Self {
            first: first - 1,
            status: "语义分析中…".into(),
            raw: body.clone(),
            text: body.replace('\t', "    "),
            gutter: numbers.join("\n"),
            truncated,
            ..Default::default()
        };
        if let Some(config) = config(path) {
            let mut highlighter = Highlighter::new();
            let mut stack = Vec::new();
            if let Ok(events) =
                highlighter.highlight(&config, preview.text.as_bytes(), None, |_| None)
            {
                for event in events {
                    match event {
                        Ok(HighlightEvent::HighlightStart(id)) => stack.push(CAPTURES[id.0]),
                        Ok(HighlightEvent::HighlightEnd) => {
                            stack.pop();
                        }
                        Ok(HighlightEvent::Source { start, end }) => {
                            if let Some(&name) = stack.last() {
                                preview.spans.push((start..end, name));
                            }
                        }
                        Err(_) => {
                            preview.spans.clear();
                            break;
                        }
                    }
                }
            }
        }
        preview
    }

    pub(super) fn apply(&mut self, result: anyhow::Result<lsp::Tokens>) {
        let fallback = if self.spans.is_empty() {
            "纯文本"
        } else {
            "Tree-sitter"
        };
        let data = match result {
            Ok(d) => d,
            Err(e) => {
                self.status = format!("{fallback} · {e}");
                return;
            }
        };
        // Map UTF-16 boundaries to displayed UTF-8 bytes. A surrogate interior is invalid.
        let mut byte = 0;
        let lines: Vec<_> = self
            .raw
            .split('\n')
            .map(|line| {
                let mut offsets = vec![Some(byte)];
                for c in line.chars() {
                    if c.len_utf16() == 2 {
                        offsets.push(None)
                    }
                    byte += if c == '\t' { 4 } else { c.len_utf8() };
                    offsets.push(Some(byte));
                }
                byte += 1;
                offsets
            })
            .collect();
        let (mut row, mut col) = (0usize, 0usize);
        for t in data.tokens.data {
            row = row.saturating_add(t.delta_line as usize);
            if t.delta_line != 0 {
                col = 0
            }
            col = col.saturating_add(t.delta_start as usize);
            let Some(line) = row.checked_sub(self.first).and_then(|r| lines.get(r)) else {
                continue;
            };
            let Some(&Some(a)) = line.get(col) else {
                continue;
            };
            let Some(b) = line[col.saturating_add(t.length as usize).min(line.len() - 1)] else {
                continue;
            };
            if a >= b || self.semantic.last().is_some_and(|(r, _)| r.end > a) {
                continue;
            }
            let Some(kind) = data.legend.token_types.get(t.token_type as usize) else {
                continue;
            };
            let has = |name: &str| {
                data.legend
                    .token_modifiers
                    .iter()
                    .take(32)
                    .enumerate()
                    .any(|(i, m)| m.as_str() == name && t.token_modifiers_bitset & (1 << i) != 0)
            };
            let name = kind.as_str();
            self.semantic.push((
                a..b,
                Meaning {
                    kind: if name == "variable" && has("readonly") {
                        "constant"
                    } else {
                        name
                    }
                    .to_owned(),
                    declaration: has("definition") || has("declaration"),
                    mutable: has("mutable"),
                    deprecated: has("deprecated"),
                    is_static: has("static"),
                },
            ));
        }
        // GPUI combines overlapping styles in hash order. Split syntax captures
        // here so the semantic foreground always wins, including inside strings.
        let mut syntax = Vec::new();
        for (range, kind) in self.spans.drain(..) {
            let mut cursor = range.start;
            let first = self.semantic.partition_point(|(r, _)| r.end <= cursor);
            for (r, _) in self.semantic[first..]
                .iter()
                .take_while(|(r, _)| r.start < range.end)
            {
                if cursor < r.start {
                    syntax.push((cursor..r.start, kind));
                }
                cursor = r.end;
            }
            if cursor < range.end {
                syntax.push((cursor..range.end, kind));
            }
        }
        self.spans = syntax;
        self.status = if self.semantic.is_empty() {
            format!("{fallback} · 无语义标记")
        } else {
            format!("LSP · {}", data.name)
        };
    }

    pub(super) fn render(&self, p: Palette) -> gpui_kit::Div {
        if self.gutter.is_empty() {
            return muted(&self.text, p);
        }
        // Soft wrap each logical line independently. A continuation never
        // increments the gutter and multi-line captures retain their color.
        let mut content = v(0.)
            .w_full()
            .min_w(px(0.))
            .py(px(10.))
            .bg(p.glass())
            .rounded(px(8.))
            .font_family("Menlo")
            .text_size(px(12.))
            .line_height(px(20.));
        let gutter_width = px(18. + 7.5 * self.gutter.lines().last().unwrap_or("").len() as f32);
        let mut offset = 0;
        for (number, line) in self.gutter.lines().zip(self.text.split('\n')) {
            let end = offset + line.len();
            let first = self.spans.partition_point(|(r, _)| r.end <= offset);
            let styles = self.spans[first..]
                .iter()
                .take_while(|(r, _)| r.start < end)
                .filter_map(|(r, name)| {
                    let local = r.start.max(offset) - offset..r.end.min(end) - offset;
                    (!local.is_empty()).then(|| {
                        (
                            local,
                            HighlightStyle {
                                color: Some(color(name, p.dark)),
                                ..Default::default()
                            },
                        )
                    })
                });
            let start = self.semantic.partition_point(|(r, _)| r.end <= offset);
            let semantic = self.semantic[start..]
                .iter()
                .take_while(|(r, _)| r.start < end)
                .map(|(r, m)| (r.start - offset..r.end - offset, m.style(p.dark)));
            let code = StyledText::new(line.to_owned())
                .with_highlights(gpui_kit::combine_highlights(styles, semantic));
            content = content.child(
                div()
                    .flex()
                    .w_full()
                    .flex_shrink_0()
                    .child(
                        div()
                            .w(gutter_width)
                            .flex_shrink_0()
                            .text_right()
                            .pr(px(8.))
                            .text_color(p.soft())
                            .border_r_1()
                            .border_color(p.line())
                            .child(number.to_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(9.))
                            .text_color(p.text())
                            .child(code),
                    ),
            );
            offset = end + 1;
        }
        v(6.).child(muted(&self.status, p)).child(content).children(
            self.truncated
                .then(|| muted("预览已截断 · 最多 120 行，每行 300 字符", p)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_queries_compile() {
        let failures: Vec<_> = [
            "rs", "py", "go", "java", "c", "cpp", "cs", "js", "jsx", "ts", "tsx", "sh", "rb",
            "lua", "swift", "php", "sql", "scala", "zig", "proto", "yaml",
        ]
        .into_iter()
        .filter(|ext| config(&format!("example.{ext}")).is_none())
        .collect();
        assert!(failures.is_empty(), "{failures:?}");
    }
    #[test]
    fn rust_uses_byte_offsets_and_original_line_numbers() {
        let p = Preview::new(
            "lib.rs",
            "// skip\nfn hello() {\n    let text = \"你好\"; // ✓\n}",
            2,
            4,
        );
        assert_eq!(p.gutter, "2\n3\n4");
        for (text, kind) in [
            ("fn", "keyword"),
            ("hello", "function"),
            ("你好", "string"),
            ("✓", "comment"),
        ] {
            assert!(
                p.spans
                    .iter()
                    .any(|(span, c)| *c == kind && p.text[span.clone()].contains(text)),
                "{text} {:?}",
                p.spans
            );
        }
        assert!(p.spans.windows(2).all(|w| w[0].0.end <= w[1].0.start));
    }
    #[test]
    fn typescript_preserves_js_and_type_captures() {
        let p = Preview::new(
            "native.ts",
            r#"function enginePath(platform: string) { return "test"; }"#,
            1,
            1,
        );
        for (token, name) in [
            ("enginePath", "function"),
            ("string", "type"),
            ("return", "keyword"),
        ] {
            assert!(
                p.spans
                    .iter()
                    .any(|(span, c)| *c == name && &p.text[span.clone()] == token),
                "{token} {:?}",
                p.spans
            );
        }
    }

    #[test]
    fn unknown_language_is_plain_text() {
        let p = Preview::new("a.unknown", "a\nb", 2, 2);
        assert!(p.spans.is_empty());
        assert_eq!(p.text, "b");
    }
}

#[cfg(test)]
mod semantic_tests {
    use super::*;
    #[test]
    fn utf16_to_display() {
        let mut p = Preview::new("a.rs", "ignored\r\n\t中🚀foo\r\nbar", 2, 3);
        p.apply(Ok(lsp::Tokens {
            name: "test",
            legend: serde_json::from_str(
                r#"{"tokenTypes":["property"],"tokenModifiers":["mutable","declaration"]}"#,
            )
            .unwrap(),
            tokens: serde_json::from_str(r#"{"data":[0,0,3,0,0,1,3,1,0,0,0,1,3,0,3,1,0,3,0,0]}"#)
                .unwrap(),
        }));
        assert_eq!(p.semantic.len(), 2);
        let (r, m) = &p.semantic[0];
        assert_eq!(&p.text[r.clone()], "foo");
        assert!(m.mutable && m.declaration);
        assert_eq!(&p.text[p.semantic[1].0.clone()], "bar");
    }
    #[test]
    #[ignore = "requires rust-analyzer, clangd and typescript-language-server"]
    fn local_servers() -> anyhow::Result<()> {
        let repo = tempfile::tempdir()?;
        let dir = &repo.path().canonicalize()?;
        std::fs::create_dir(dir.join("src"))?;
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
        )?;
        let files = [
            (
                "src/lib.rs",
                "mod model; pub fn read(input: model::Item) -> i32 { /*🚀*/ input.value }",
            ),
            (
                "test.ts",
                "interface Item { value: number }; function read(input: Item) { return /*🚀*/ input.value; }",
            ),
            (
                "test.cpp",
                "struct Item { int value; }; int read(Item input) { return /*🚀*/ input.value; }",
            ),
        ];
        std::fs::write(dir.join("src/model.rs"), "pub struct Item {pub value:i32}")?;
        for (file, code) in files {
            std::fs::write(dir.join(file), code)?;
        }
        for args in [
            vec!["init", "-q"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=a@b.c",
                "commit",
                "--no-gpg-sign",
                "-qm",
                "sample",
            ],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .status()?
                    .success()
            );
        }
        let mut session = lsp::Session::default();
        for (file, code) in files {
            std::fs::write(dir.join(file), "dirty")?;
            for _ in 0..2 {
                let mut p = Preview::new(file, code, 1, 1);
                p.apply(Ok(futures_lite::future::block_on(session.query(
                    dir.to_str().unwrap(),
                    "HEAD",
                    file,
                ))?));
                let names: Vec<_> = p
                    .semantic
                    .iter()
                    .map(|(r, m)| (&p.text[r.clone()], m.kind.as_str()))
                    .collect();
                assert!(p.spans.iter().all(|(r, _)| {
                    p.semantic
                        .iter()
                        .all(|(s, _)| r.end <= s.start || s.end <= r.start)
                }));
                assert!(
                    names.contains(&("input", "parameter"))
                        && names.contains(&("value", "property"))
                );
            }
        }
        Ok(())
    }
}
