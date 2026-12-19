//! Soft file-role priors for the existing fusion shortlist. Keep paths
//! searchable even when a project ships only the compiled distribution.
use super::{generated, terms};

pub(super) struct SourcePreference {
    artifacts: bool,
    declarations: bool,
    examples: bool,
}

impl SourcePreference {
    pub(super) fn new(task: &str) -> Self {
        let words = terms(task);
        let mentions = |names: &[&str]| words.split_whitespace().any(|w| names.contains(&w));
        Self {
            artifacts: mentions(&[
                "dist",
                "bundle",
                "bundled",
                "minified",
                "distribution",
                "codegen",
                "generated",
                "sourcemap",
                "打包",
                "产物",
                "生成",
            ]),
            declarations: mentions(&[
                "declaration",
                "declarations",
                "typings",
                "types",
                "interface",
                "声明",
                "类型",
                "接口",
            ]),
            examples: mentions(&[
                "example",
                "examples",
                "demo",
                "docs",
                "documentation",
                "示例",
                "文档",
                "演示",
            ]),
        }
    }

    pub(super) fn weight(&self, path: &str) -> f32 {
        let in_dir = |names: &[&str]| path.split('/').any(|part| names.contains(&part));
        let js = path.ends_with(".js") || path.ends_with(".cjs") || path.ends_with(".mjs");
        if generated(path)
            || (js
                && (in_dir(&["dist", "bundles"])
                    || path.ends_with(".min.js")
                    || path.ends_with(".bundle.js")))
        {
            return if self.artifacts { 1. } else { 0.35 };
        }
        if !self.declarations
            && [".d.ts", ".d.cts", ".d.mts"]
                .iter()
                .any(|ext| path.ends_with(ext))
        {
            return 0.72;
        }
        if !self.examples && in_dir(&["examples", "demos", "docs", "storybook"]) {
            return 0.75;
        }
        1.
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
