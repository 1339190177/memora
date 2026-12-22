//! Only the SDK's code index is persisted. Handles, file stamps, credentials
//! and external sources never enter the cache. The host owns the directory.
use anyhow::{Context, Result, ensure};
use memora_code::{GitRepo, Report};
use memora_storage::Connection;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
};

pub struct Store {
    pub db: Connection,
    _lock: Option<File>,
}

impl Store {
    pub fn open(root: &str) -> Result<Self> {
        let args = std::env::args_os().skip(1).collect::<Vec<_>>();
        if args.is_empty() {
            return Ok(Self {
                db: memora_storage::open_in_memory()?,
                _lock: None,
            });
        }
        let [flag, directory, scope] = args.as_slice() else {
            anyhow::bail!("invalid index options");
        };
        ensure!(
            flag == "--index-directory" && !scope.is_empty(),
            "invalid index options"
        );
        let repo = GitRepo::open(root)?;
        let worktree = repo.worktree_root()?;
        let key = repo.index_namespace(scope.to_str().context("invalid index scope")?)?;
        let directory = Path::new(directory);
        let parent = directory
            .ancestors()
            .find(|p| p.exists())
            .context("invalid index directory")?;
        ensure!(
            directory.is_absolute() && !parent.canonicalize()?.starts_with(&worktree),
            "index directory must be outside the worktree"
        );
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(directory)?;
        let dir = directory.canonicalize()?;
        ensure!(
            !dir.starts_with(&worktree),
            "index directory must be outside the worktree"
        );
        let mut options = File::options();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let lock = options.open(dir.join(format!("{key}.lock")))?;
        lock.try_lock().context("index already in use")?;
        let path = dir.join(format!("{key}.sqlite3"));
        ensure!(!path.is_symlink(), "invalid index file");
        drop(options.open(&path)?);
        let db = memora_storage::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Bound the private page cache while avoiding random disk spills during
        // a first build of the symbol graph. Only this connection is affected.
        db.pragma_update(None, "cache_size", -65536)?;
        Ok(Self {
            db,
            _lock: Some(lock),
        })
    }
}

#[derive(Default)]
pub struct Progress {
    committed: Option<Committed>,
    pub refreshing: bool,
    pub failure: Option<&'static str>,
    pub scanned: usize,
    pub total: usize,
}

struct Committed {
    head: Option<String>,
    generation: String,
    stats: Value,
}

impl Progress {
    pub fn status(&self, head: Option<&str>) -> Value {
        let last = self.committed.as_ref();
        let stale = last.is_some_and(|c| c.head.as_deref() != head || self.failure.is_some());
        let state = if last.is_none() {
            "not_ready"
        } else if stale {
            "stale"
        } else {
            "ready"
        };
        json!({
            "state": state, "refreshing": self.refreshing,
            "generation": last.map(|c| &c.generation),
            "lexical": last.is_some(), "graph": last.is_some(),
            "queryEncoder": "disabled", "pendingBodies": 0,
            "coverage": last.map(|c| &c.stats),
            "reason": self.failure.or(if stale {Some("head_changed")} else {None}),
            "scanned": self.scanned, "total": self.total
        })
    }

    pub fn begin(&mut self) {
        self.refreshing = true;
        self.scanned = 0;
        self.total = 0;
    }

    pub fn publish(&mut self, head: Option<String>, generation: String, report: &Report) {
        self.committed = Some(Committed {
            head,
            generation,
            stats: json!({
                "files": report.updated + report.reused, "skipped": report.skipped,
                "parsed": report.parsed, "reused": report.reused,
                "updated": report.updated, "removed": report.removed,
            }),
        });
        self.refreshing = false;
        self.failure = None;
    }

    pub fn unchanged(&self, head: Option<&str>, report: &Report) -> Option<String> {
        self.committed
            .as_ref()
            .filter(|last| {
                self.failure.is_none()
                    && last.head.as_deref() == head
                    && report.updated == 0
                    && report.removed == 0
            })
            .map(|last| last.generation.clone())
    }
}

// Derive a stable version from committed inputs. HEAD alone misses local edits.
// The single writer only needs this pass on first use and after mutations.
pub fn generation(db: &Connection, root: &str, head: Option<&str>) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(root.as_bytes());
    hash.update(&[0]);
    hash.update(head.unwrap_or_default().as_bytes());
    let mut stmt = db.prepare("SELECT path,digest FROM code_file WHERE project=? ORDER BY path")?;
    let mut rows = stmt.query([root])?;
    while let Some(row) = rows.next()? {
        hash.update(&[0]);
        hash.update(row.get_ref(0)?.as_str()?.as_bytes());
        hash.update(&[0]);
        hash.update(row.get_ref(1)?.as_str()?.as_bytes());
    }
    Ok(hash.finalize().to_hex().to_string())
}
