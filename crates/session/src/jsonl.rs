use crate::model::{SCHEMA, SessionDocument, SessionHeader, SessionItem};
use crate::{MAX_INPUT_BYTES, MAX_ITEMS, MAX_LINE_BYTES};
use anyhow::{Context as _, Result, ensure};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

pub const MAX_SESSION_ID_LEN: usize = 128;

pub fn validate_session_id(id: &str) -> Result<()> {
    ensure!(!id.is_empty(), "session id is empty");
    ensure!(
        id.len() <= MAX_SESSION_ID_LEN,
        "session id exceeds {MAX_SESSION_ID_LEN} bytes"
    );
    ensure!(
        id.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'),
        "session id is not a safe filename"
    );
    Ok(())
}

pub fn write_session(path: &Path, session: &SessionDocument) -> Result<()> {
    validate_session_id(&session.header.id)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    write_nofollow(path, encode_session(session)?.as_bytes())?;
    Ok(())
}

pub fn write_session_in_project(
    project: &Path,
    relative: &str,
    session: &SessionDocument,
) -> Result<()> {
    validate_session_id(&session.header.id)?;
    write_project_bytes(project, relative, encode_session(session)?.as_bytes())
}

pub fn write_project_bytes(project: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    let path = prepare_project_path(project, relative)?;
    write_nofollow(&path, bytes)
}

pub fn refuse_symlinked_project_path(project: &Path, relative: &str) -> Result<()> {
    let _ = walk_project_path(project, relative, false)?;
    Ok(())
}

pub fn encode_session(session: &SessionDocument) -> Result<String> {
    let mut out = String::new();
    out.push_str(&serde_json::to_string(&session.header)?);
    out.push('\n');
    for item in &session.items {
        out.push_str(&serde_json::to_string(item)?);
        out.push('\n');
    }
    Ok(out)
}

pub fn read_session(path: &Path) -> Result<SessionDocument> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    parse_session(&bytes)
}

pub fn parse_session(bytes: &[u8]) -> Result<SessionDocument> {
    ensure!(
        bytes.len() <= MAX_INPUT_BYTES,
        "session JSONL exceeds byte limit"
    );
    ensure!(!bytes.contains(&0), "session JSONL contains NUL");
    let text = std::str::from_utf8(bytes).context("session JSONL is not UTF-8")?;
    let mut header = None;
    let mut items = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        ensure!(
            line.len() <= MAX_LINE_BYTES,
            "session line {} is too large",
            index + 1
        );
        let value: serde_json::Value = serde_json::from_str(line)
            .with_context(|| format!("session line {} is not JSON", index + 1))?;
        let record = value.get("record").and_then(|v| v.as_str()).unwrap_or("");
        if header.is_none() {
            ensure!(
                record == "session",
                "universal session must start with a session record"
            );
            let parsed: SessionHeader = serde_json::from_value(value)?;
            ensure!(parsed.schema == SCHEMA, "unsupported session schema");
            validate_session_id(&parsed.id)?;
            header = Some(parsed);
            continue;
        }
        ensure!(
            record == "item",
            "universal session items must use record=item"
        );
        ensure!(items.len() < MAX_ITEMS, "session exceeds item limit");
        let item: SessionItem = serde_json::from_value(value)?;
        ensure!(item.schema == SCHEMA, "unsupported session item schema");
        items.push(item);
    }
    Ok(SessionDocument {
        header: header.context("universal session is missing a header")?,
        items,
    })
}

fn prepare_project_path(project: &Path, relative: &str) -> Result<PathBuf> {
    walk_project_path(project, relative, true)
}

fn walk_project_path(project: &Path, relative: &str, create_parents: bool) -> Result<PathBuf> {
    ensure!(!relative.is_empty(), "project path is empty");
    let relative_path = Path::new(relative);
    ensure!(
        !relative_path.is_absolute(),
        "project path must be relative"
    );
    let mut current = project.to_path_buf();
    let components: Vec<_> = relative_path.components().collect();
    ensure!(!components.is_empty(), "project path is empty");
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            anyhow::bail!("project path is not allowed");
        };
        current.push(name);
        let is_last = index + 1 == components.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "refusing to follow symlink {}",
                    current.display()
                );
                if !is_last {
                    ensure!(meta.is_dir(), "{} is not a directory", current.display());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if create_parents && !is_last {
                    fs::create_dir(&current)
                        .with_context(|| format!("create {}", current.display()))?;
                    let created = fs::symlink_metadata(&current)?;
                    ensure!(
                        !created.file_type().is_symlink() && created.is_dir(),
                        "refusing to follow symlink {}",
                        current.display()
                    );
                }
            }
            Err(err) => return Err(err).with_context(|| format!("stat {}", current.display())),
        }
    }
    Ok(current)
}

fn write_nofollow(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(
            !meta.file_type().is_symlink(),
            "refusing to write through symlink {}",
            path.display()
        );
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if let Some(flag) = nofollow_flag() {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(flag);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("write {}", path.display()))?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(unix)]
fn nofollow_flag() -> Option<i32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        Some(0x20000)
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        Some(0x0100)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        None
    }
}
