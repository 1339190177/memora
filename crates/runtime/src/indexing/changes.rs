//! A filesystem event only wakes the indexer. Git visibility and the file
//! digest remain authoritative, including for atomic saves and branch switches.
use super::{Arc, AtomicBool, Duration, Instant, Ordering, thread};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;

pub(super) struct Changes {
    _watcher: Option<RecommendedWatcher>,
    pending: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl Changes {
    pub(super) fn new(project: &str) -> Self {
        let pending = Arc::new(AtomicBool::new(false));
        let flag = pending.clone();
        let worker = thread::current();
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if let Ok(e) = event
                && !e.need_rescan()
                && (matches!(e.kind, EventKind::Access(_))
                    || !e.paths.iter().any(|path| relevant(path)))
            {
                return;
            }
            if !flag.swap(true, Ordering::Release) {
                worker.unpark();
            }
        })
        .and_then(|mut w| {
            w.watch(Path::new(project), RecursiveMode::Recursive)?;
            Ok(w)
        })
        .ok(); // On unsupported filesystems the periodic scan still runs.
        Self {
            _watcher: watcher,
            pending,
            deadline: None,
        }
    }

    /// Bound coalescing from the first event, so a burst cannot starve work.
    pub(super) fn next(&mut self, poll: Instant) -> Instant {
        if self.pending.swap(false, Ordering::Acquire) && self.deadline.is_none() {
            self.deadline = Some(Instant::now() + Duration::from_millis(35));
        }
        self.deadline.map_or(poll, |at| at.min(poll))
    }

    pub(super) fn scanned(&mut self) {
        self.deadline = None;
    }
}

fn relevant(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|s| s.to_str()),
        Some(".gitignore" | "index" | "exclude" | "Cargo.toml" | "go.mod")
    ) || memora_context::code::TrackedTree::supports(path)
}
