//! Cache the Git part of CO_CHANGES_WITH across CLI invocations.
use super::{MAX_COCHANGE_FILES, hash_bytes, table_exists};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::process::Command;

const HISTORY_LIMIT: usize = 128;
const PAIR_LIMIT: usize = 128;
type Pair = (String, String);

#[derive(Default)]
pub(super) struct Cochanges {
    pub pairs: Vec<Pair>,
    cache_key: Option<String>,
}

impl Cochanges {
    pub(super) fn save(&self, db: &Connection, project: &str) -> Result<()> {
        if let Some(key) = &self.cache_key {
            db.execute(
                "INSERT INTO graph_git_cochange(project,input_key,pairs) VALUES(?1,?2,?3)
                 ON CONFLICT(project) DO UPDATE SET input_key=excluded.input_key,pairs=excluded.pairs",
                params![project, key, serde_json::to_string(&self.pairs)?],
            )?;
        }
        Ok(())
    }
}

pub(super) fn read(
    db: &Connection,
    project: &str,
    root: &Path,
    use_cache: bool,
) -> Result<Cochanges> {
    if !root.join(".git").exists() {
        return Ok(Cochanges::default());
    }
    let mut paths = BTreeSet::new();
    for (table, sql) in [
        ("code_file", "SELECT path FROM code_file WHERE project=?"),
        (
            "work_checkpoint_change",
            "SELECT DISTINCT path FROM work_checkpoint_change WHERE project=?",
        ),
    ] {
        if table_exists(db, table)? {
            let mut stmt = db.prepare_cached(sql)?;
            for path in stmt.query_map([project], |row| row.get::<_, String>(0))? {
                paths.insert(path?);
            }
        }
    }
    if paths.len() < 2 {
        return Ok(Cochanges::default());
    }

    let Some(history) = History::read(root) else {
        return Ok(Cochanges {
            pairs: scan(root, "HEAD", &paths).unwrap_or_default(),
            cache_key: None,
        });
    };
    let key = history.cache_key(&paths);
    if use_cache {
        let cached: Option<String> = db
            .query_row(
                "SELECT pairs FROM graph_git_cochange WHERE project=? AND input_key=?",
                params![project, key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(pairs) = cached.and_then(|value| serde_json::from_str(&value).ok()) {
            return Ok(Cochanges {
                pairs,
                cache_key: None,
            });
        }
    }

    let Some(pairs) = scan(root, &history.head, &paths) else {
        return Ok(Cochanges::default());
    };
    // Git can deepen a clone during the scan. Publish the cache entry only
    // if the history state observed before and after the scan matches.
    let cache_key = (History::read(root).as_ref() == Some(&history)).then_some(key);
    Ok(Cochanges { pairs, cache_key })
}

#[derive(PartialEq, Eq)]
struct History {
    head: String,
    shallow: Vec<u8>,
    config: Vec<u8>,
    worktree_config: Vec<u8>,
}

impl History {
    fn read(root: &Path) -> Option<Self> {
        if [
            "GIT_REPLACE_REF_BASE",
            "GIT_GRAFT_FILE",
            "GIT_SHALLOW_FILE",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_GLOBAL",
        ]
        .into_iter()
        .any(|key| std::env::var_os(key).is_some())
        {
            return None;
        }
        Self::read_files(root).or_else(|| Self::read_with_git(root))
    }

    /// Read the files-based ref store directly on ordinary checkouts.
    /// Leave alternate layouts and Git directory overrides to rev-parse.
    fn read_files(root: &Path) -> Option<Self> {
        if [
            "GIT_DIR",
            "GIT_COMMON_DIR",
            "GIT_WORK_TREE",
            "GIT_NAMESPACE",
        ]
        .into_iter()
        .any(|key| std::env::var_os(key).is_some())
        {
            return None;
        }
        let gitdir = root.join(".git");
        let gitdir = if gitdir.is_dir() {
            gitdir
        } else {
            let pointer = std::fs::read_to_string(gitdir).ok()?;
            root.join(
                pointer
                    .trim_end_matches(['\r', '\n'])
                    .strip_prefix("gitdir: ")?,
            )
        };
        let common_path = read_optional(&gitdir.join("commondir"))?;
        let common = match std::str::from_utf8(&common_path)
            .ok()?
            .trim_end_matches(['\r', '\n'])
        {
            "" => gitdir.clone(),
            path => gitdir.join(path),
        };
        for path in ["info/grafts", "refs/replace", "reftable"] {
            if common.join(path).try_exists().ok()? {
                return None;
            }
        }

        let packed = read_optional(&common.join("packed-refs"))?;
        let packed = std::str::from_utf8(&packed).ok()?;
        if packed.lines().any(|line| {
            line.split_once(' ')
                .is_some_and(|(_, name)| name.starts_with("refs/replace/"))
        }) {
            return None;
        }
        let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
        let head = if let Some(reference) = head.trim_end().strip_prefix("ref: ") {
            if !reference.starts_with("refs/heads/")
                || !Path::new(reference)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return None;
            }
            let loose = read_optional(&common.join(reference))?;
            if loose.is_empty() {
                packed
                    .lines()
                    .find_map(|line| {
                        let (oid, name) = line.split_once(' ')?;
                        (name == reference).then_some(oid)
                    })?
                    .to_owned()
            } else {
                std::str::from_utf8(&loose).ok()?.trim_end().to_owned()
            }
        } else {
            head.trim_end().to_owned()
        };
        if !is_oid(&head) {
            return None;
        }
        Some(Self {
            head,
            shallow: read_optional(&common.join("shallow"))?,
            config: read_optional(&common.join("config"))?,
            worktree_config: read_optional(&gitdir.join("config.worktree"))?,
        })
    }

    fn read_with_git(root: &Path) -> Option<Self> {
        // Git resolves the shared shallow file and per-worktree HEAD, including
        // packed refs, without walking or diffing commits.
        let output = git(root)
            .args([
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "shallow",
                "--git-path",
                "info/grafts",
                "--git-path",
                "config",
                "--git-path",
                "config.worktree",
                "--glob=refs/replace/*",
                "--verify",
                "HEAD",
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = std::str::from_utf8(&output.stdout).ok()?;
        let mut lines = stdout.lines();
        let shallow = Path::new(lines.next()?);
        let grafts = Path::new(lines.next()?);
        let config = Path::new(lines.next()?);
        let worktree_config = Path::new(lines.next()?);
        let head = lines.next()?;
        // Replaced objects and grafts can change history without changing HEAD.
        if lines.next().is_some()
            || !is_oid(head)
            || !grafts.is_absolute()
            || grafts.try_exists().ok()?
        {
            return None;
        }
        Some(Self {
            head: head.to_owned(),
            shallow: read_optional(shallow)?,
            config: read_optional(config)?,
            worktree_config: read_optional(worktree_config)?,
        })
    }

    fn cache_key(&self, paths: &BTreeSet<String>) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"graph git cochange v2");
        hash_bytes(&mut hasher, self.head.as_bytes());
        hash_bytes(&mut hasher, &self.shallow);
        hash_bytes(&mut hasher, &self.config);
        hash_bytes(&mut hasher, &self.worktree_config);
        hash_bytes(&mut hasher, config_override_digest().as_bytes());
        for path in paths {
            hash_bytes(&mut hasher, path.as_bytes());
        }
        hasher.finalize().to_hex().to_string()
    }
}

fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

// Preserve runtime Git config overrides without persisting their values.
fn config_override_digest() -> blake3::Hash {
    let mut overrides = std::env::vars_os()
        .filter(|(key, _)| {
            let Some(key) = key.to_str() else {
                return false;
            };
            matches!(
                key,
                "GIT_CONFIG_PARAMETERS" | "GIT_CONFIG_COUNT" | "GIT_CONFIG_NOSYSTEM"
            ) || key.starts_with("GIT_CONFIG_KEY_")
                || key.starts_with("GIT_CONFIG_VALUE_")
        })
        .collect::<Vec<_>>();
    overrides.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = blake3::Hasher::new();
    for (key, value) in overrides {
        hash_bytes(&mut hasher, key.as_encoded_bytes());
        hash_bytes(&mut hasher, value.as_encoded_bytes());
    }
    hasher.finalize()
}

fn read_optional(path: &Path) -> Option<Vec<u8>> {
    if !path.is_absolute() {
        return None;
    }
    match std::fs::read(path) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    }
}

fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn scan(root: &Path, revision: &str, paths: &BTreeSet<String>) -> Option<Vec<Pair>> {
    const SEPARATOR: &str = "--memora-commit--";
    let output = git(root)
        .args([
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "log",
            "--no-relative",
            "--name-only",
            "--pretty=format:--memora-commit--",
            "-n",
            &HISTORY_LIMIT.to_string(),
            revision,
            "--",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pairs = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut flush = |files: &mut BTreeSet<_>| {
        if files.len() > 1 && files.len() <= MAX_COCHANGE_FILES {
            let selected: Vec<_> = files
                .iter()
                .copied()
                .filter(|path| paths.contains(*path))
                .collect();
            for (i, left) in selected.iter().enumerate() {
                for right in &selected[i + 1..] {
                    pairs.insert((*left, *right));
                }
            }
        }
        files.clear();
    };
    for line in text.lines() {
        if line == SEPARATOR {
            flush(&mut files);
        } else if !line.is_empty() {
            files.insert(line);
        }
    }
    flush(&mut files);
    Some(
        pairs
            .into_iter()
            .take(PAIR_LIMIT)
            .map(|(left, right)| (left.to_owned(), right.to_owned()))
            .collect(),
    )
}
