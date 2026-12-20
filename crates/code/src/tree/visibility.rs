//! Per-search Git visibility. Always read the current index. Ask Git about
//! ignore rules for each path before use, without walking every directory.
use super::{git_command, visible, working_graph_file};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Stdio},
};

pub(super) fn search_git() -> &'static Path {
    #[cfg(target_os = "macos")]
    if let Some(program) = apple_git() {
        return program;
    }
    Path::new("git")
}

// The macOS system Git is a launcher. Resolve the selected tool once per
// process, only when the launcher is what PATH would otherwise select.
// Never replace a user's wrapper, relative PATH or explicit toolchain.
#[cfg(target_os = "macos")]
fn system_launcher(path: &std::ffi::OsStr) -> bool {
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            return false;
        }
        let candidate = dir.join("git");
        match candidate.try_exists() {
            Ok(true) => return candidate == Path::new("/usr/bin/git"),
            Ok(false) => {}
            Err(_) => return false,
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn apple_git() -> Option<&'static Path> {
    use std::{env, process::Command, sync::OnceLock};
    // Some launchers (including system Python) export SDKROOT. Let
    // xcrun resolve in that environment, and only reuse it for the same SDK.
    static RESOLVED: OnceLock<Option<(Option<std::ffi::OsString>, PathBuf)>> = OnceLock::new();
    let sdk = env::var_os("SDKROOT");
    if ["DEVELOPER_DIR", "TOOLCHAINS", "GIT_EXEC_PATH"]
        .iter()
        .any(|key| env::var_os(key).is_some())
        || !system_launcher(&env::var_os("PATH")?)
    {
        return None;
    }
    RESOLVED
        .get_or_init(|| {
            let out = Command::new("/usr/bin/xcrun")
                .args(["--find", "git"])
                .current_dir("/")
                .output()
                .ok()?;
            let path = PathBuf::from(std::str::from_utf8(&out.stdout).ok()?.trim_end());
            (out.status.success() && path.is_absolute() && path.ends_with("git"))
                .then(|| (sdk.clone(), path))
        })
        .as_ref()
        .filter(|(selected, path)| selected == &sdk && path.is_file())
        .map(|(_, path)| path.as_path())
}

pub(crate) struct Visibility {
    paths: HashMap<String, bool>,
    checker: Option<(Ignore, Tracked)>,
    pending: Option<std::thread::JoinHandle<Result<Self>>>,
}

impl Visibility {
    pub(crate) fn checked(paths: Vec<String>) -> Self {
        Self {
            paths: paths.into_iter().map(|p| (p, true)).collect(),
            checker: None,
            pending: None,
        }
    }

    fn full(root: &Path) -> Result<Self> {
        Ok(Self::checked(
            visible(root, true)?
                .map(|(paths, _)| paths)
                .unwrap_or_default(),
        ))
    }

    pub(crate) fn start(root: &Path, full_walk: bool) -> Result<Self> {
        let directory = root.to_owned();
        let worker = std::thread::Builder::new()
            .name("memora-code-visibility".into())
            .spawn(move || {
                let mut timer = crate::IndexTimer::start();
                let paths = Self::search(&directory, full_walk)?;
                timer.lap("search.visible", paths.len());
                Ok(paths)
            });
        match worker {
            Ok(worker) => {
                let mut paths = Self::checked(Vec::new());
                paths.pending = Some(worker);
                Ok(paths)
            }
            Err(_) => Self::search(root, full_walk),
        }
    }

    pub(crate) fn wait(&mut self) -> Result<()> {
        if let Some(worker) = self.pending.take() {
            let mut timer = crate::IndexTimer::start();
            *self = worker
                .join()
                .map_err(|_| anyhow::anyhow!("Git visibility check stopped"))??;
            timer.lap("search.visibility_wait", self.len());
        }
        Ok(())
    }

    fn search(root: &Path, full_walk: bool) -> Result<Self> {
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "project directory changed"
        );
        // Dense routing may need to inspect the whole project.
        if full_walk {
            return Self::full(root);
        }
        let mut timer = crate::IndexTimer::start();
        let program = search_git();
        timer.lap("git.resolve", 1);
        // Start the longer command first. Always reap it, including when
        // the ignore checker cannot start.
        let listing = git_command(root, program)
            .args(["ls-files", "--cached", "-t", "-z", "--", "."])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(listing) = listing else {
            return Self::full(root);
        };
        let checker = Ignore::start(root, program);
        let tracked = listing.wait_with_output().context("git ls-files")?;
        timer.lap("git.tracked", 1);
        let Ok(checker) = checker else {
            return Self::full(root);
        };
        if !tracked.status.success() {
            return Self::full(root);
        }
        let Some(list) = Tracked::parse(tracked.stdout) else {
            return Self::full(root);
        };
        timer.lap("git.filter", list.entries.len());
        Ok(Self {
            paths: HashMap::new(),
            checker: Some((checker, list)),
            pending: None,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.checker
            .as_ref()
            .map_or(self.paths.len(), |(_, list)| list.entries.len())
    }

    // Ask about the next group of expansion seeds in one pipe round trip.
    // Never share Git answers across requests. A malformed response discards
    // the entire group and uses the existing fail-closed walk.
    pub(crate) fn prime<'a>(&mut self, paths: impl Iterator<Item = &'a str>) -> Result<()> {
        self.wait()?;
        let Some((checker, list)) = &mut self.checker else {
            return Ok(());
        };
        let mut group = Vec::new();
        for path in paths {
            if !self.paths.contains_key(path)
                && !group.contains(&path)
                && list.contains(path)
                && !crate::vendored(path)
                && working_graph_file(Path::new(path), true)
            {
                group.push(path);
            }
        }
        if group.is_empty() {
            return Ok(());
        }
        match checker.batch(&group) {
            Ok(allowed) => self
                .paths
                .extend(group.into_iter().map(str::to_owned).zip(allowed)),
            Err(_) => {
                let mut full = Self::full(&checker.root)?;
                full.paths.retain(|p, _| list.contains(p));
                *self = full;
            }
        }
        Ok(())
    }

    pub(crate) fn contains(&mut self, path: &str) -> Result<bool> {
        self.wait()?;
        if let Some(allow) = self.paths.get(path) {
            return Ok(*allow);
        }
        let Some((checker, list)) = &mut self.checker else {
            return Ok(false);
        };
        if !list.contains(path)
            || crate::vendored(path)
            || !working_graph_file(Path::new(path), true)
        {
            return Ok(false);
        }
        let mut timer = crate::IndexTimer::start();
        let result = checker.allows(path);
        timer.lap("git.candidate", 1);
        match result {
            Ok(allow) => {
                self.paths.insert(path.to_owned(), allow);
                Ok(allow)
            }
            Err(_) => {
                // A missing or ambiguous reply never counts as permission.
                let mut full = Self::full(&checker.root)?;
                full.paths.retain(|p, _| list.contains(p));
                *self = full;
                Ok(self.paths.contains_key(path))
            }
        }
    }

    pub(crate) fn matching(
        &mut self,
        filter: impl Fn(&str) -> bool,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.wait()?;
        let candidates: Vec<String> = if let Some((_, list)) = &self.checker {
            list.entries
                .iter()
                .filter_map(|range| std::str::from_utf8(&list.bytes[range.clone()]).ok())
                .filter(|p| filter(p))
                .map(str::to_owned)
                .collect()
        } else {
            self.paths.keys().filter(|p| filter(p)).cloned().collect()
        };
        let mut result = Vec::new();
        for path in candidates {
            if self.contains(&path)? {
                result.push(path);
                if result.len() == limit {
                    break;
                }
            }
        }
        Ok(result)
    }
}

impl Drop for Visibility {
    fn drop(&mut self) {
        // An early query error must not leave a listing or child behind.
        if let Some(worker) = self.pending.take() {
            let _ = worker.join();
        }
    }
}

// Keep Git's sorted NUL-delimited output and borrow its path bytes. Only
// the paths we actually consult need owned strings and cached decisions.
struct Tracked {
    bytes: Vec<u8>,
    entries: Vec<std::ops::Range<usize>>,
}

impl Tracked {
    fn parse(bytes: Vec<u8>) -> Option<Self> {
        let mut entries = Vec::new();
        let mut start = 0;
        for (end, _) in bytes.iter().enumerate().filter(|(_, b)| **b == 0) {
            // Sparse and unmerged entries need the original index-aware walk.
            if !bytes[start..end].starts_with(b"H ") || end <= start + 2 {
                return None;
            }
            entries.push(start + 2..end);
            start = end + 1;
        }
        if start != bytes.len() || !entries.is_sorted_by_key(|r| &bytes[r.clone()]) {
            return None;
        }
        Some(Self { bytes, entries })
    }

    fn contains(&self, path: &str) -> bool {
        self.entries
            .binary_search_by(|r| self.bytes[r.clone()].cmp(path.as_bytes()))
            .is_ok()
    }
}

struct Ignore {
    root: PathBuf,
    child: Child,
    stdout: BufReader<ChildStdout>,
    field: Vec<u8>,
}

impl Ignore {
    fn start(root: &Path, program: &Path) -> Result<Self> {
        let mut child = git_command(root, program)
            .args([
                "check-ignore",
                "--no-index",
                "--stdin",
                "-z",
                "--verbose",
                "--non-matching",
            ])
            .env("GIT_FLUSH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Ok(Self {
            root: root.to_owned(),
            child,
            stdout,
            field: Vec::new(),
        })
    }

    fn field(&mut self) -> Result<&[u8]> {
        self.field.clear();
        self.stdout.read_until(0, &mut self.field)?;
        ensure!(
            self.field.pop() == Some(0),
            "truncated Git check-ignore reply"
        );
        Ok(&self.field)
    }

    fn allows(&mut self, path: &str) -> Result<bool> {
        let request = format!("./{path}\0");
        self.child
            .stdin
            .as_mut()
            .context("Git check-ignore closed")?
            .write_all(request.as_bytes())?;
        self.reply(request.as_bytes())
    }

    fn batch(&mut self, paths: &[&str]) -> Result<Vec<bool>> {
        // Bound writes by the POSIX minimum PIPE_BUF. Git may block on
        // stdout, so drain a complete batch before writing the next one.
        const PIPE_BUF_MIN: usize = 512;
        let mut pending = paths;
        let mut results = Vec::with_capacity(paths.len());
        let mut buf = Vec::new();
        while !pending.is_empty() {
            buf.clear();
            let mut count = 0;
            for path in pending {
                if count > 0 && buf.len() + path.len() + 3 > PIPE_BUF_MIN {
                    break;
                }
                // Relative prefix protects literal names beginning with ':'.
                buf.extend_from_slice(b"./");
                buf.extend_from_slice(path.as_bytes());
                buf.push(0);
                count += 1;
            }
            self.child
                .stdin
                .as_mut()
                .context("Git check-ignore closed")?
                .write_all(&buf)?;
            for request in buf.split_inclusive(|b| *b == 0) {
                results.push(self.reply(request)?);
            }
            pending = &pending[count..];
        }
        Ok(results)
    }

    fn reply(&mut self, request: &[u8]) -> Result<bool> {
        let no_source = self.field()?.is_empty();
        let no_line = self.field()?.is_empty();
        let pattern = self.field()?;
        // Git prints a leading ! for an explicit re-inclusion. An escaped
        // literal exclamation mark is printed with its leading backslash.
        let allow = if no_source && no_line && pattern.is_empty() {
            true
        } else {
            ensure!(
                !no_source && !no_line && !pattern.is_empty(),
                "invalid Git ignore record"
            );
            pattern.starts_with(b"!")
        };
        ensure!(
            self.field()? == &request[..request.len() - 1],
            "Git check-ignore path mismatch"
        );
        Ok(allow)
    }
}

impl Drop for Ignore {
    fn drop(&mut self) {
        let mut timer = crate::IndexTimer::start();
        self.child.stdin.take();
        let _ = self.child.wait();
        timer.lap("git.close", 1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::git;
    use super::*;
    use std::fs;

    fn run(root: &Path, args: &[&str]) -> Result<()> {
        let output = git(root).args(args).output()?;
        ensure!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    fn tracked_list_handles_literal_bytes_and_rejects_ambiguous_output() {
        let list = Tracked::parse(b"H a b.rs\0H file\n.rs\0H z.rs\0H \xff.rs\0".to_vec()).unwrap();
        for path in ["a b.rs", "file\n.rs", "z.rs"] {
            assert!(list.contains(path));
        }
        assert!(!list.contains("a") && !list.contains("Z.rs"));
        for data in ["H a.rs", "H z\0H a\0", "S a.rs\0", "M a.rs\0", "H \0"] {
            assert!(Tracked::parse(data.as_bytes().to_owned()).is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn prefer_user_git_over_apple_launcher() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("git"), "")?;
        let system = Path::new("/usr/bin");
        assert!(system_launcher(system.as_os_str()));
        for first in [dir.path(), Path::new("."), Path::new("")] {
            assert!(!system_launcher(&std::env::join_paths([first, system])?));
        }
        Ok(())
    }

    #[test]
    fn background_check_propagates_errors_without_hits() -> Result<()> {
        let mut pending = Visibility::start(Path::new("not-absolute"), false)?;
        assert!(pending.wait().is_err());
        Ok(())
    }

    #[test]
    fn lazy_matches_git_walk_and_refreshes_between_requests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        run(&root, &["init", "-q"])?;
        for sub in ["nested", "hidden", "vendor"] {
            fs::create_dir(root.join(sub))?;
        }
        let names = [
            "kept.rs",
            "hidden/a.rs",
            "nested/kept.rs",
            "nested/no.rs",
            "!bang.rs",
            "info.rs",
            "vendor/x.rs",
            "Cargo.toml",
            "gone.rs",
            "readme.bin",
        ];
        for name in names {
            fs::write(root.join(name), "")?;
        }
        #[cfg(unix)]
        for name in [":magic.rs", "tab\tline\n.rs"] {
            fs::write(root.join(name), "")?;
        }
        fs::write(
            root.join(".gitignore"),
            "hidden/\n!hidden/a.rs\n\\!bang.rs\n",
        )?;
        fs::write(root.join("nested/.gitignore"), "*.rs\n!kept.rs\n")?;
        fs::write(root.join(".git/info/exclude"), "/info.rs\n")?;
        run(&root, &["add", "-f", "--", "."])?;
        fs::write(root.join("untracked.rs"), "")?;
        for base in [root.clone(), root.join("nested")] {
            let expected = visible(&base, true)?.unwrap().0;
            let mut lazy = Visibility::start(&base, false)?;
            lazy.prime(names.iter().copied().chain(["untracked.rs", "kept.rs"]))?;
            let mut actual = lazy.matching(|_| true, usize::MAX)?;
            actual.sort();
            assert_eq!(actual, expected);
            assert!(lazy.checker.is_some());
            assert!(!lazy.contains("untracked.rs")?);
        }
        fs::write(root.join(".gitignore"), "/kept.rs\n")?;
        run(&root, &["rm", "-q", "--cached", "gone.rs"])?;
        let mut next = Visibility::search(&root, false)?;
        assert!(!next.contains("kept.rs")? && !next.contains("gone.rs")?);
        assert!(next.contains("hidden/a.rs")?);
        Ok(())
    }

    #[test]
    fn pipelined_ignore_reads_drain_multiple_batches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        run(&root, &["init", "-q"])?;
        fs::write(root.join(".gitignore"), "*private.rs\n")?;
        let paths = (0..80)
            .map(|n| {
                format!(
                    "some-long-source-file-{n}-{}.rs",
                    if n % 2 == 0 { "private" } else { "public" }
                )
            })
            .collect::<Vec<_>>();
        for path in &paths {
            fs::write(root.join(path), "")?;
        }
        run(&root, &["add", "-f", "--", "."])?;
        let mut lazy = Visibility::search(&root, false)?;
        lazy.prime(paths.iter().map(String::as_str))?;
        assert!(lazy.checker.is_some());
        for (i, p) in paths.iter().enumerate() {
            assert_eq!(lazy.paths.get(p), Some(&(i % 2 == 1)));
        }
        Ok(())
    }

    #[test]
    fn broken_checker_and_skip_worktree_fall_back_to_full_walk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        run(&root, &["init", "-q"])?;
        fs::write(root.join("private.rs"), "")?;
        fs::write(root.join("public.rs"), "")?;
        fs::write(root.join(".gitignore"), "private.rs\n")?;
        run(&root, &["add", "-f", "--", "."])?;
        let mut lazy = Visibility::search(&root, false)?;
        let child = &mut lazy.checker.as_mut().unwrap().0.child;
        child.kill()?;
        child.wait()?;
        lazy.prime(["private.rs", "public.rs"].into_iter())?;
        assert!(!lazy.contains("private.rs")?);
        assert!(lazy.checker.is_none() && lazy.contains("public.rs")?);
        run(&root, &["update-index", "--skip-worktree", ".gitignore"])?;
        let mut sparse = Visibility::search(&root, false)?;
        assert!(sparse.checker.is_none() && !sparse.contains("private.rs")?);
        Ok(())
    }
}
