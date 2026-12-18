//! A cheap change detector for an open Git project. Metadata only wakes the
//! indexer. The content digest remains authoritative whenever we refresh.
use crate::parse;
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

#[derive(PartialEq, Eq)]
pub struct TrackedTree {
    pub(super) root: PathBuf,
    pub(super) files: Vec<(String, Option<(SystemTime, u64)>)>,
    pub(super) skipped: usize,
}

impl TrackedTree {
    pub fn read(project: &str) -> Result<Self> {
        Self::discover(project)?.context("code-index requires a Git working tree")
    }

    /// A folder may be opened for memory only, outside any Git project.
    pub fn discover(project: &str) -> Result<Option<Self>> {
        let root = Path::new(project);
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "expected canonical project"
        );
        let output = Command::new("git")
            .args([
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "ls-files",
                "--cached",
                "-z",
                "--deduplicate",
                "--",
                ".",
            ])
            .current_dir(root)
            .output()
            .context("git ls-files")?;
        if !output.status.success() {
            return Ok(None);
        }
        let mut files = Vec::new();
        let mut skipped = 0;
        for path in output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(path) = std::str::from_utf8(path) else {
                skipped += 1;
                continue;
            };
            if parse::grammar(Path::new(path)).is_none() {
                continue;
            }
            let stamp = match root.join(path).symlink_metadata() {
                Ok(m) if m.is_file() => Some((m.modified()?, m.len())),
                Ok(_) => None,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            files.push((path.to_owned(), stamp));
        }
        Ok(Some(Self {
            root: root.into(),
            files,
            skipped,
        }))
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Break timestamp ties by the stable Git path order.
    pub fn recent(&self, limit: usize) -> Vec<&str> {
        let mut files = self
            .files
            .iter()
            .filter_map(|(path, stamp)| {
                stamp.map(|(time, _)| (std::cmp::Reverse(time), path.as_str()))
            })
            .collect::<Vec<_>>();
        files.sort_unstable();
        files
            .into_iter()
            .take(limit)
            .map(|(_, path)| path)
            .collect()
    }
}

pub(super) struct ParsedFile {
    pub digest: String,
    pub symbols: Vec<parse::Symbol>,
    pub imports: Vec<crate::imports::Import>,
}

pub(super) enum Change {
    Skipped,
    Unchanged,
    Updated(ParsedFile),
}

impl TrackedTree {
    // Use independent parsers and a bounded read-ahead per core. Only the
    // caller writes SQLite, always in Git order (including after cancellation).
    pub(super) fn parse_files(
        &self,
        previous: &std::collections::BTreeMap<String, String>,
        mut accept: impl FnMut(&str, Change) -> Result<()>,
    ) -> Result<()> {
        let parse_one = |path: &str| -> Result<Change> {
            let Some(src) = crate::read(&self.root, path)? else {
                return Ok(Change::Skipped);
            };
            let digest = crate::digest(&src);
            if previous.get(path) == Some(&digest) {
                return Ok(Change::Unchanged);
            }
            let language = parse::grammar(Path::new(path)).context("unsupported tracked source")?;
            let (symbols, imports) = parse::extract(language, &src)?;
            Ok(Change::Updated(ParsedFile {
                digest,
                symbols,
                imports,
            }))
        };
        let lanes = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4);
        if lanes == 1 || self.files.len() < 32 {
            for (path, _) in &self.files {
                accept(path, parse_one(path)?)?;
            }
            return Ok(());
        }
        std::thread::scope(|scope| {
            let mut receivers = Vec::with_capacity(lanes);
            for i in 0..lanes {
                let (tx, rx) = std::sync::mpsc::sync_channel(2);
                receivers.push(rx);
                scope.spawn(move || {
                    for (path, _) in self.files.iter().skip(i).step_by(lanes) {
                        if tx.send(parse_one(path)).is_err() {
                            break;
                        }
                    }
                });
            }
            for (i, (path, _)) in self.files.iter().enumerate() {
                accept(path, receivers[i % lanes].recv()??)?;
            }
            Ok(())
        })
    }
}
