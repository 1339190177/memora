//! Opt-in measurements for memora-benchmarks/eval/indexing. Emit only fixed stage names,
//! process-relative microseconds and counts, never paths, text or vectors.
use serde::{Deserialize, Serialize};
use std::{io::Write, str::FromStr, sync::OnceLock, time::Instant};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndexProfile {
    #[default]
    Full,
    Fast,
    SyntaxOnly,
}

pub(crate) const STRUCTURAL_RELATIONS: [&str; 2] = ["DEFINES", "CONTAINS"];

impl IndexProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Fast => "fast",
            Self::SyntaxOnly => "syntax-only",
        }
    }

    pub fn relation_set(self) -> Vec<&'static str> {
        let semantic: &[&str] = match self {
            Self::Full => &crate::relations::RELATION_TYPES,
            Self::Fast => &[
                "CALLS",
                "IMPORTS",
                "CONSTRUCTS",
                "CONFIGURES",
                "HANDLES_ROUTE",
                "HANDLES_TOOL",
                "RESOURCE_DEPENDS_ON",
            ],
            Self::SyntaxOnly => &[],
        };
        STRUCTURAL_RELATIONS
            .into_iter()
            .chain(semantic.iter().copied())
            .collect()
    }

    pub fn skipped_relation_families(self) -> Vec<String> {
        let allowed = self.relation_set();
        Self::Full
            .relation_set()
            .into_iter()
            .filter(|kind| !allowed.contains(kind))
            .map(String::from)
            .collect()
    }
}

impl FromStr for IndexProfile {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "full" => Ok(Self::Full),
            "fast" => Ok(Self::Fast),
            "syntax-only" | "syntax_only" => Ok(Self::SyntaxOnly),
            _ => Err(format!("unknown indexing profile: {value}")),
        }
    }
}

static START: OnceLock<Option<Instant>> = OnceLock::new();

pub struct IndexTimer(Option<(Instant, Instant)>);

impl IndexTimer {
    pub fn start() -> Self {
        let clock = START.get_or_init(|| {
            (std::env::var_os("MEMORA_INDEX_PROFILE").as_deref() == Some(std::ffi::OsStr::new("1")))
                .then(Instant::now)
        });
        Self(clock.map(|origin| (origin, Instant::now())))
    }

    pub fn lap(&mut self, stage: &'static str, items: usize) {
        self.record(stage, "-", items, 0);
    }

    pub fn record(&mut self, stage: &'static str, kind: &'static str, items: usize, bytes: usize) {
        let Some((origin, begin)) = self.0 else {
            return;
        };
        let end = Instant::now();
        let offset = begin.duration_since(origin);
        // The workbench and querying CLIs may share stderr. Format first
        // so independent processes cannot interleave fields in one line.
        let line = format!(
            "memora-index\t{}\t{}\t{}\t{stage}\t{kind}\t{items}\t{bytes}\n",
            std::process::id(),
            offset.as_micros(),
            end.duration_since(begin).as_micros()
        );
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
        self.0 = Some((origin, Instant::now()));
    }
}
