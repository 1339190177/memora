//! Per-search Git visibility. Always read the current index. Ask Git about
//! ignore rules for each path before use, without walking every directory.
use super::{git, visible, working_graph_file};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Stdio},
};

pub(crate) struct Visibility {
    paths: HashMap<String, Option<bool>>,
    checker: Option<Ignore>,
}

impl Visibility {
    pub(crate) fn checked(paths: Vec<String>) -> Self {
        Self {
            paths: paths.into_iter().map(|p| (p, Some(true))).collect(),
            checker: None,
        }
    }

    fn full(root: &Path) -> Result<Self> {
        Ok(Self::checked(
            visible(root, true)?
                .map(|(paths, _)| paths)
                .unwrap_or_default(),
        ))
    }

    pub(crate) fn search(root: &Path, full_walk: bool) -> Result<Self> {
        ensure!(
            root.is_absolute() && root.canonicalize()? == root,
            "project directory changed"
        );
        // Dense routing may need to inspect the whole project.
        if full_walk {
            return Self::full(root);
        }
        let Ok(checker) = Ignore::start(root) else {
            return Self::full(root);
        };
        let mut timer = crate::IndexTimer::start();
        let tracked = git(root)
            .args(["ls-files", "--cached", "-t", "-z", "--", "."])
            .output()
            .context("git ls-files")?;
        timer.lap("git.tracked", 1);
        if !tracked.status.success() {
            return Self::full(root);
        }
        let mut paths = HashMap::new();
        for entry in tracked.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            // Git can use an indexed .gitignore for skip-worktree entries.
            // Keep the original index-aware walk for sparse or unmerged trees.
            let Some(path) = entry.strip_prefix(b"H ") else {
                return Self::full(root);
            };
            if let Ok(path) = std::str::from_utf8(path) {
                paths.insert(path.to_owned(), None);
            }
        }
        timer.lap("git.filter", paths.len());
        Ok(Self {
            paths,
            checker: Some(checker),
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    pub(crate) fn contains(&mut self, path: &str) -> Result<bool> {
        match self.paths.get(path) {
            None => return Ok(false),
            Some(Some(value)) => return Ok(*value),
            Some(None) => {}
        }
        let allow = if crate::vendored(path) || !working_graph_file(Path::new(path), true) {
            false
        } else {
            let checker = self
                .checker
                .as_mut()
                .context("missing Git visibility check")?;
            let mut timer = crate::IndexTimer::start();
            let result = checker.allows(path);
            timer.lap("git.candidate", 1);
            match result {
                Ok(allow) => allow,
                Err(_) => {
                    // A missing or ambiguous reply never counts as permission.
                    let full = Self::full(&checker.root)?;
                    self.checker = None;
                    self.paths.retain(|p, _| full.paths.contains_key(p));
                    self.paths.values_mut().for_each(|v| *v = Some(true));
                    return Ok(self.paths.contains_key(path));
                }
            }
        };
        *self.paths.get_mut(path).unwrap() = Some(allow);
        Ok(allow)
    }

    pub(crate) fn matching(
        &mut self,
        filter: impl Fn(&str) -> bool,
        limit: usize,
    ) -> Result<Vec<String>> {
        let candidates = self
            .paths
            .keys()
            .filter(|p| filter(p))
            .cloned()
            .collect::<Vec<_>>();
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

struct Ignore {
    root: PathBuf,
    child: Child,
    stdout: BufReader<ChildStdout>,
    field: Vec<u8>,
}

impl Ignore {
    fn start(root: &Path) -> Result<Self> {
        let mut child = git(root)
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
        // A relative prefix protects literal names beginning with ':' from
        // pathspec interpretation. NUL framing preserves tabs and newlines.
        let request = format!("./{path}");
        let stdin = self
            .child
            .stdin
            .as_mut()
            .context("Git check-ignore closed")?;
        stdin.write_all(request.as_bytes())?;
        stdin.write_all(&[0])?;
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
            self.field()? == request.as_bytes(),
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
            let mut lazy = Visibility::search(&base, false)?;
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
    fn broken_checker_and_skip_worktree_fall_back_to_full_walk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        run(&root, &["init", "-q"])?;
        fs::write(root.join("private.rs"), "")?;
        fs::write(root.join("public.rs"), "")?;
        fs::write(root.join(".gitignore"), "private.rs\n")?;
        run(&root, &["add", "-f", "--", "."])?;
        let mut lazy = Visibility::search(&root, false)?;
        let child = &mut lazy.checker.as_mut().unwrap().child;
        child.kill()?;
        child.wait()?;
        assert!(!lazy.contains("private.rs")?);
        assert!(lazy.checker.is_none() && lazy.contains("public.rs")?);
        run(&root, &["update-index", "--skip-worktree", ".gitignore"])?;
        let mut sparse = Visibility::search(&root, false)?;
        assert!(sparse.checker.is_none() && !sparse.contains("private.rs")?);
        Ok(())
    }
}
