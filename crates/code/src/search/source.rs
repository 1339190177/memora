//! Soft priors for implementation searches. Never remove files from the index:
//! a generated client, example or declaration can itself be the requested code.
use super::{Intent, terms};
use std::path::Path;

pub(super) struct SourcePreference {
    artifacts: bool,
    tests: bool,
    docs: bool,
    declarations: bool,
    topic: Option<String>,
}

pub(super) fn test_path(path: &str) -> bool {
    path.split(['/', '.', '_', '-'])
        .any(|part| matches!(part, "test" | "tests" | "spec"))
}

impl SourcePreference {
    pub(super) fn new(task: &str) -> Self {
        let words = terms(task);
        let mentions = |options: &[&str]| words.split_whitespace().any(|w| options.contains(&w));
        let first = task.lines().next().unwrap_or_default().trim();
        let topic = first
            .strip_prefix('[')
            .and_then(|s| s.split_once(']'))
            .or_else(|| first.split_once(':'))
            .map(|(label, _)| label.trim())
            .filter(|label| {
                (5..=48).contains(&label.len())
                    && label.split_whitespace().count() <= 3
                    && label
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
            })
            .map(|label| label.replace([' ', '_', '-'], "").to_ascii_lowercase())
            .filter(|s| {
                !matches!(
                    s.as_str(),
                    "issue" | "title" | "error" | "feature" | "description"
                )
            });
        let lower = task.to_ascii_lowercase();
        Self {
            artifacts: mentions(&[
                "dist",
                "bundle",
                "bundled",
                "minified",
                "distribution",
                "codegen",
                "sourcemap",
                "打包",
                "产物",
            ]) || [
                "generated code",
                "generated file",
                "generated client",
                "generated source",
                "生成代码",
                "生成文件",
            ]
            .iter()
            .any(|s| lower.contains(s)),
            tests: Intent::detect(task) == Intent::Tests
                || mentions(&["spec", "fixture", "benchmark", "snapshot", "基准"]),
            docs: mentions(&[
                "doc",
                "docs",
                "documentation",
                "example",
                "examples",
                "demo",
                "tutorial",
                "示例",
                "文档",
                "演示",
            ]),
            declarations: mentions(&[
                "types",
                "类型",
                "typing",
                "typings",
                "declaration",
                "declarations",
                "interface",
                "声明",
                "接口",
            ]) || task.contains(".d.ts"),
            topic,
        }
    }

    // A component heading can also name the stateful hook behind it.
    // This is a reason to preserve a leader, not to promote every hook.
    pub(super) fn matching_hook(&self, path: &str) -> bool {
        self.topic.as_ref().is_some_and(|topic| {
            let path = Path::new(path);
            matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("js" | "jsx" | "ts" | "tsx")
            ) && path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("use"))
                .is_some_and(|s| s.starts_with(char::is_uppercase) && s.eq_ignore_ascii_case(topic))
        })
    }

    /// A component heading names a module even if its default export is
    /// anonymous.
    pub(super) fn evidence(&self, path: &str) -> f32 {
        if self.topic.is_none() {
            return 0.;
        }
        let Some(stem) = Path::new(path).file_stem().and_then(|s| s.to_str()) else {
            return 0.;
        };
        if let Some(topic) = &self.topic
            && stem.replace(['_', '-'], "").eq_ignore_ascii_case(topic)
        {
            return if Path::new(path)
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|d| d == stem)
            {
                4.
            } else {
                1.5
            };
        }
        0.
    }

    pub(super) fn deprioritize(&self, path: &str) -> bool {
        !self.artifacts
            && (path
                .split('/')
                .any(|p| matches!(p, "dist" | "bundles" | "generated" | "__generated__"))
                || path.ends_with(".min.js")
                || path.ends_with(".bundle.js"))
    }

    pub(super) fn requests_tests(&self) -> bool {
        self.tests
    }

    pub(super) fn weight(&self, path: &str) -> f32 {
        let directory = |choices: &[&str]| path.split('/').any(|p| choices.contains(&p));
        if self.deprioritize(path) {
            return 0.22;
        }
        if !self.tests
            && (directory(&["__tests__", "__snapshots__", "fixtures", "testdata"])
                || test_path(path))
        {
            return 0.55;
        }
        if !self.docs && directory(&["docs", "examples", "demos", "tutorials", "storybook"]) {
            return 0.55;
        }
        if !self.declarations
            && [".d.ts", ".d.mts", ".d.cts", ".pyi"]
                .iter()
                .any(|s| path.ends_with(s))
        {
            return 0.6;
        }
        1.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_evidence_requires_a_whole_name() {
        let q = SourcePreference::new("[DateRange] delimiters appear twice");
        assert!(q.evidence("DateRange/DateRange.tsx") > q.evidence("DateRange.tsx"));
        assert!(q.matching_hook("src/useDateRange.ts"));
        assert!(!q.matching_hook("src/useDateRangeDemo.ts"));
        assert!(!q.matching_hook("src/useDateRange.py"));
        assert_eq!(q.evidence("DateRangeDemo.tsx"), 0.);
        assert_eq!(
            SourcePreference::new("[Bug] DateRange").evidence("Bug.ts"),
            0.
        );
    }

    #[test]
    fn production_default_is_reversible_and_matches_complete_segments() {
        let source = SourcePreference::new("where is folding handled?");
        assert_eq!(source.weight("src/distribution/contest.ts"), 1.);
        for (path, query) in [
            ("web/dist/app.js", "find the minified bundle"),
            ("gen/app.min.js", "打包产物在哪里"),
            ("ui/menu.d.cts", "find the type declaration"),
            ("ui/menu.spec.ts", "which test exercises the menu"),
            ("docs/app.ts", "文档中的用法"),
        ] {
            assert!(source.weight(path) < 1.);
            assert_eq!(SourcePreference::new(query).weight(path), 1.);
        }
    }

    #[test]
    fn roles_follow_the_request_and_preserve_headers() {
        let source = SourcePreference::new("find the request handler");
        for path in [
            "dist/app.mjs",
            "web/app.min.js",
            "api.d.cts",
            "docs/demo.tsx",
            "generated/api.rs",
        ] {
            assert!(source.weight(path) < 1.);
        }
        for path in [
            "src/dist.rs",
            "distribution/app.js",
            "lib/api.h",
            "src/api.ts",
        ] {
            assert_eq!(source.weight(path), 1.);
        }
        let requested = SourcePreference::new("打包产物的类型声明和示例");
        for path in ["dist/app.js", "api.d.ts", "examples/main.rs"] {
            assert_eq!(requested.weight(path), 1.);
        }
    }
}
