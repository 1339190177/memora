//! Path selection for committed graph queries and exports.
use crate::{git, parse};
use anyhow::{Context, Result, ensure};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) const MAX_RULE_BYTES: usize = 128 * 1024;
const MAX_RULE_FILES: usize = 128;
const MAX_RULE_LINES: usize = 8192;

#[derive(Default)]
pub struct RevisionPathRules {
    exclude: Option<Gitignore>,
    include: Option<Gitignore>,
    fingerprint: [u8; 32],
    lines: usize,
}

impl RevisionPathRules {
    /// Read caller-selected policy files once, then use the captured rules for
    /// both cache lookup and file selection.
    pub fn from_files(project: &Path, ignore: &[PathBuf], include: &[PathBuf]) -> Result<Self> {
        ensure!(
            ignore.len() + include.len() <= MAX_RULE_FILES,
            "too many explicit graph rule files"
        );
        let read = |paths: &[PathBuf]| {
            paths
                .iter()
                .map(|path| read_rule_file(&project.join(path)))
                .collect::<Result<Vec<_>>>()
        };
        Self::compile(&read(ignore)?, &read(include)?)
    }

    /// Each string contains one gitignore-style rule.
    pub fn from_patterns(ignore: &[String], include: &[String]) -> Result<Self> {
        ensure!(
            ignore
                .iter()
                .chain(include)
                .all(|line| !line.contains(['\r', '\n'])),
            "send each graph rule as a separate pattern"
        );
        fn join(patterns: &[String]) -> Result<Vec<String>> {
            if patterns.is_empty() {
                return Ok(Vec::new());
            }
            ensure!(
                patterns.len() <= MAX_RULE_LINES
                    && patterns
                        .iter()
                        .map(|line| line.len().saturating_add(1))
                        .sum::<usize>()
                        <= MAX_RULE_BYTES,
                "explicit graph rules exceed the size limit"
            );
            Ok(vec![patterns.join("\n")])
        }
        Self::compile(&join(ignore)?, &join(include)?)
    }

    fn compile(ignore: &[String], include: &[String]) -> Result<Self> {
        if ignore.is_empty() && include.is_empty() {
            return Ok(Self::default());
        }
        let mut lines = 0;
        let exclude = build_matcher(ignore.iter().map(String::as_str), false, &mut lines)?;
        let allow = build_matcher(include.iter().map(String::as_str), true, &mut lines)?;
        let mut hash = blake3::Hasher::new();
        for group in [ignore, include] {
            hash.update(&(group.len() as u64).to_le_bytes());
            for text in group {
                hash.update(&(text.len() as u64).to_le_bytes());
                hash.update(text.as_bytes());
            }
        }
        Ok(Self {
            exclude,
            include: allow,
            fingerprint: *hash.finalize().as_bytes(),
            lines,
        })
    }

    pub(crate) fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    pub(crate) fn select(&self, repo: &git::GitRepo, commit: &str) -> Result<RevisionPaths> {
        let listed = repo.regular_tree_paths(commit, |path| {
            let file = Path::new(path);
            policy_file(path) || git::is_resolution_manifest(file) || parse::supports(file)
        })?;
        let policy_files: Vec<_> = listed
            .iter()
            .filter(|path| policy_file(path))
            .cloned()
            .collect();
        ensure!(
            policy_files.len() <= MAX_RULE_FILES,
            "too many committed graph rule files"
        );
        let mut graph = None;
        let mut git_rules = BTreeMap::new();
        let mut lines = self.lines;
        for (path, content) in repo.policy_blobs(commit, &policy_files)? {
            let matcher = build_matcher([content.as_str()], false, &mut lines)
                .with_context(|| format!("invalid committed graph rule file {path:?}"))?;
            if path == ".graphignore" {
                graph = matcher;
            } else if let Some(matcher) = matcher {
                let directory = Path::new(&path).parent().unwrap_or(Path::new(""));
                git_rules.insert(directory.to_path_buf(), matcher);
            }
        }

        let mut selected = RevisionPaths::default();
        for rel in listed {
            if policy_file(&rel) {
                continue;
            }
            let path = Path::new(&rel);
            let is_source = parse::supports(path);
            if !self.visible(path, &graph, &git_rules) {
                selected.summary.excluded_source_files += usize::from(is_source);
                continue;
            }
            if git::is_resolution_manifest(path) {
                selected.manifests.push(rel.clone());
            }
            if is_source {
                selected.source.push(rel);
            }
        }
        selected.summary.selected_source_files = selected.source.len();
        Ok(selected)
    }

    pub(crate) fn has_explicit_rules(&self) -> bool {
        self.exclude.is_some() || self.include.is_some()
    }

    pub(crate) fn explicit_verdict(&self, path: &Path) -> Option<bool> {
        Self::verdict(path, [&self.include, &self.exclude])
    }

    fn verdict<'a>(
        path: &Path,
        rules: impl IntoIterator<Item = &'a Option<Gitignore>>,
    ) -> Option<bool> {
        rules.into_iter().flatten().find_map(|rules| {
            let matched = rules.matched_path_or_any_parents(path, false);
            (!matched.is_none()).then(|| matched.is_whitelist())
        })
    }

    fn visible(
        &self,
        path: &Path,
        graph: &Option<Gitignore>,
        git_rules: &BTreeMap<PathBuf, Gitignore>,
    ) -> bool {
        if let Some(visible) = self
            .explicit_verdict(path)
            .or_else(|| Self::verdict(path, [graph]))
        {
            return visible;
        }
        for dir in path.ancestors().skip(1) {
            if let Some(rules) = git_rules.get(dir) {
                let rel = path
                    .strip_prefix(dir)
                    .expect("a path starts with its ancestor");
                let verdict = rules.matched_path_or_any_parents(rel, false);
                if !verdict.is_none() {
                    return verdict.is_whitelist();
                }
            }
        }
        !git::skip_revision_path(path.to_str().expect("Git listing is UTF-8"))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub(crate) struct PathSelectionSummary {
    pub(crate) selected_source_files: usize,
    pub(crate) excluded_source_files: usize,
}

#[derive(Default)]
pub(crate) struct RevisionPaths {
    pub(crate) source: Vec<String>,
    pub(crate) manifests: Vec<String>,
    pub(crate) summary: PathSelectionSummary,
}

fn policy_file(path: &str) -> bool {
    path == ".graphignore"
        || Path::new(path)
            .file_name()
            .is_some_and(|name| name == ".gitignore")
}

fn build_matcher<'a>(
    files: impl IntoIterator<Item = &'a str>,
    include: bool,
    lines: &mut usize,
) -> Result<Option<Gitignore>> {
    let mut builder = GitignoreBuilder::new("");
    for contents in files {
        ensure!(
            contents.len() <= MAX_RULE_BYTES && !contents.contains('\0'),
            "invalid graph rule file contents"
        );
        for line in contents
            .strip_prefix('\u{feff}')
            .unwrap_or(contents)
            .lines()
        {
            *lines += 1;
            ensure!(*lines <= MAX_RULE_LINES, "too many graph path rules");
            ensure!(line.len() <= 4096, "graph path rule exceeds 4096 bytes");
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            if include {
                if let Some(pattern) = line.strip_prefix('!') {
                    if pattern.starts_with(['#', '!']) {
                        builder.add_line(None, &format!("\\{pattern}"))?;
                    } else {
                        builder.add_line(None, pattern)?;
                    }
                } else {
                    builder.add_line(None, &format!("!{line}"))?;
                }
            } else {
                builder.add_line(None, line)?;
            }
        }
    }
    let matcher = builder.build()?;
    Ok((!matcher.is_empty()).then_some(matcher))
}

fn read_rule_file(path: &Path) -> Result<String> {
    let read = || -> Result<_> {
        ensure!(path.metadata()?.is_file(), "expected regular file");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "expected regular file");
        ensure!(
            metadata.len() <= MAX_RULE_BYTES as u64,
            "rule file is too large"
        );
        let mut contents = String::new();
        file.take(MAX_RULE_BYTES as u64 + 1)
            .read_to_string(&mut contents)?;
        ensure!(contents.len() <= MAX_RULE_BYTES, "rule file is too large");
        Ok(contents)
    };
    read().with_context(|| format!("could not read graph rule file {}", path.display()))
}
