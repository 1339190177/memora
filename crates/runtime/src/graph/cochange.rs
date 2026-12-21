//! Cache the Git part of CO_CHANGES_WITH across CLI invocations.
use super::{MAX_COCHANGE_FILES, hash_bytes, table_exists};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;
use std::path::Path;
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
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_GLOBAL",
        ]
        .into_iter()
        .any(|key| std::env::var_os(key).is_some())
        {
            return None;
        }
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
            || !matches!(head.len(), 40 | 64)
            || !head.bytes().all(|byte| byte.is_ascii_hexdigit())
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
        hasher.update(b"graph git cochange v1");
        hash_bytes(&mut hasher, self.head.as_bytes());
        hash_bytes(&mut hasher, &self.shallow);
        hash_bytes(&mut hasher, &self.config);
        hash_bytes(&mut hasher, &self.worktree_config);
        for path in paths {
            hash_bytes(&mut hasher, path.as_bytes());
        }
        hasher.finalize().to_hex().to_string()
    }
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
