//! Disambiguate mixed-language results using explicit scope and lexical ownership.
use super::{CodeIndex, Scores, han};
use anyhow::Result;
use std::collections::HashMap;

pub(super) use crate::lang::Family as Language;

impl Language {
    pub(super) fn request(task: &str) -> Option<Self> {
        let mut selected = None;
        for token in task.split(|c: char| han(c) || !c.is_alphanumeric() && c != '_') {
            let language = match token.to_ascii_lowercase().as_str() {
                "java" => Self::Java,
                "csharp" => Self::CSharp,
                "objc" => Self::Objc,
                "php" => Self::Php,
                "bash" => Self::Bash,
                "zsh" => Self::Zsh,
                "ruby" => Self::Ruby,
                "lua" => Self::Lua,
                "swift" => Self::Swift,
                "scala" => Self::Scala,
                "dart" => Self::Dart,
                "zig" => Self::Zig,
                "clojure" | "clj" | "cljc" => Self::Clojure,
                "clojurescript" | "cljs" => Self::ClojureScript,
                "r" if token == "R" => Self::R,
                "cue" if token == "CUE" => Self::Cue,
                "elixir" => Self::Elixir,
                "erlang" => Self::Erlang,
                "haskell" => Self::Haskell,
                "ocaml" => Self::Ocaml,
                "perl" => Self::Perl,
                "julia" | "jl" => Self::Julia,
                "fsharp" => Self::FSharp,
                "groovy" => Self::Groovy,
                "kotlin" => Self::Kotlin,
                "cpp" => Self::Cpp,
                "rust" => Self::Rust,
                "golang" => Self::Go,
                "go" if token == "Go" => Self::Go,
                "python" => Self::Python,
                "javascript" | "jsx" => Self::JavaScript,
                "typescript" | "tsx" => Self::TypeScript,
                _ => continue,
            };
            if selected.is_some_and(|old| old != language) {
                return None;
            }
            selected = Some(language);
        }
        selected
    }
}

impl CodeIndex<'_> {
    // Two independent nested methods pointing to the same enclosing function
    // are evidence for its implementation. Require actual source containment,
    // not just a matching type name elsewhere in the project.
    pub(super) fn support_enclosing_functions(&self, scores: &mut Scores) -> Result<()> {
        let mut seeds = scores
            .iter()
            .filter(|(_, c)| c.score > 0.)
            .map(|(&id, c)| (id, c.score))
            .collect::<Vec<_>>();
        seeds.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut parents = HashMap::<i64, (usize, f32)>::new();
        let mut query = self.db.prepare_cached(
            "SELECT p.id FROM code_symbol s JOIN code_symbol p ON p.file=s.file
             WHERE s.id=? AND p.kind='function' AND s.qualified=p.qualified||'::'||s.name
             AND p.first_line<=s.first_line AND p.last_line>=s.last_line",
        )?;
        for (id, score) in seeds.into_iter().take(12) {
            for parent in query.query_map([id], |r| r.get::<_, i64>(0))? {
                let entry = parents.entry(parent?).or_default();
                entry.0 += 1;
                entry.1 = entry.1.max(score);
            }
        }
        for (id, (count, best)) in parents {
            if count >= 2 {
                let c = scores.entry(id).or_default();
                c.score = c.score.max(0.85 * best);
            }
        }
        Ok(())
    }
}
