//! Opt-in measurements for eval/indexing. Emit only fixed stage names,
//! process-relative microseconds and counts, never paths, text or vectors.
use std::{io::Write, sync::OnceLock, time::Instant};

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
