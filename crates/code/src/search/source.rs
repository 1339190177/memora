//! Soft priors for implementation searches. Never remove files from the index:
//! a generated client, example or declaration can itself be the requested code.
use super::{Intent, terms};

pub(super) struct SourcePreference {
    artifacts: bool,
    tests: bool,
    docs: bool,
    declarations: bool,
}

impl SourcePreference {
    pub(super) fn new(task: &str) -> Self {
        let words = terms(task);
        let mentions = |options: &[&str]| words.split_whitespace().any(|w| options.contains(&w));
        Self {
            artifacts: mentions(&[
                "dist",
                "bundle",
                "bundled",
                "minified",
                "distribution",
                "codegen",
                "sourcemap",
                "generated",
                "打包",
                "产物",
                "生成",
            ]),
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
        }
    }

    pub(super) fn weight(&self, path: &str) -> f32 {
        let directory = |choices: &[&str]| path.split('/').any(|p| choices.contains(&p));
        if !self.artifacts
            && (directory(&["dist", "bundles", "generated", "__generated__"])
                || path.ends_with(".min.js")
                || path.ends_with(".bundle.js"))
        {
            return 0.22;
        }
        if !self.tests
            && (directory(&["__tests__", "__snapshots__", "fixtures", "testdata"])
                || path
                    .split(['/', '.', '_', '-'])
                    .any(|p| matches!(p, "test" | "tests" | "spec")))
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
