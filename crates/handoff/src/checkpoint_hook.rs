//! Optional Git hook management for checkpoint capture.
//!
//! Hooks are opt-in. Installation never clobbers a user hook: Memora writes a
//! delimited managed block into a POSIX shell hook, or refuses binary and
//! non-shell interpreters. Capture handlers are best-effort and never abort
//! `git commit`.

use crate::git::{self, git_stdout};
use anyhow::{Context as _, Result, bail, ensure};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const HOOK_BEGIN: &str = "# >>> memora checkpoint hook >>>";
pub const HOOK_END: &str = "# <<< memora checkpoint hook <<<";
const PREPARE_COMMIT_MSG: &str = "prepare-commit-msg";
const COMMIT_MSG: &str = "commit-msg";
const POST_COMMIT: &str = "post-commit";
const PRE_PUSH: &str = "pre-push";
const CAPTURE_HOOKS: [&str; 3] = [PREPARE_COMMIT_MSG, COMMIT_MSG, POST_COMMIT];
const SCISSORS_MARK: &str = ">8";

#[derive(Clone, Debug)]
pub struct HookInstallRequest {
    pub executable: PathBuf,
    pub project: PathBuf,
    pub db: PathBuf,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct HookFileStatus {
    pub name: String,
    pub installed: bool,
    pub user_hook: bool,
    pub path: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct HookStatus {
    pub hooks_path: String,
    pub prepare_commit_msg: HookFileStatus,
    pub commit_msg: HookFileStatus,
    pub post_commit: HookFileStatus,
    pub pre_push: HookFileStatus,
}

pub fn resolve_hooks_dir(repo: &Path) -> Result<PathBuf> {
    ensure!(
        git::is_work_tree(repo),
        "checkpoint hooks require a Git working tree"
    );
    let raw = git_stdout(repo, &["rev-parse", "--git-path", "hooks"])?;
    let text = String::from_utf8(raw).context("git hooks path is not UTF-8")?;
    let trimmed = text.trim();
    ensure!(!trimmed.is_empty(), "git hooks path is empty");
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(repo.join(path))
    }
}

pub fn install_hooks(repo: &Path, request: &HookInstallRequest) -> Result<HookStatus> {
    install_hooks_with_publication(repo, request, None)
}

pub fn install_hooks_with_publication(
    repo: &Path,
    request: &HookInstallRequest,
    remote: Option<&str>,
) -> Result<HookStatus> {
    if let Some(remote) = remote {
        git::checkpoint_remote_url(repo, remote, true)?;
    }
    let hooks_dir = resolve_hooks_dir(repo)?;
    fs::create_dir_all(&hooks_dir)
        .with_context(|| format!("cannot create hooks directory {}", hooks_dir.display()))?;
    let names = CAPTURE_HOOKS.into_iter().chain(remote.map(|_| PRE_PUSH));
    validate_managed_hooks(&hooks_dir, names.clone())?;
    for name in names {
        let block = if name == PRE_PUSH {
            pre_push_block(request, remote.expect("publication remote"))
        } else {
            managed_block(name, request)
        };
        install_one(&hooks_dir, name, &block)?;
    }
    hook_status(repo)
}

pub fn uninstall_hooks(repo: &Path) -> Result<HookStatus> {
    let hooks_dir = resolve_hooks_dir(repo)?;
    for name in CAPTURE_HOOKS.into_iter().chain([PRE_PUSH]) {
        uninstall_one(&hooks_dir, name)?;
    }
    hook_status(repo)
}

pub fn hook_status(repo: &Path) -> Result<HookStatus> {
    let hooks_dir = resolve_hooks_dir(repo)?;
    Ok(HookStatus {
        hooks_path: hooks_dir.display().to_string(),
        prepare_commit_msg: file_status(&hooks_dir, PREPARE_COMMIT_MSG)?,
        commit_msg: file_status(&hooks_dir, COMMIT_MSG)?,
        post_commit: file_status(&hooks_dir, POST_COMMIT)?,
        pre_push: file_status(&hooks_dir, PRE_PUSH)?,
    })
}

pub fn has_harness_session_trailer(message: &str) -> bool {
    message.lines().any(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        lower.starts_with("harness-session:")
            && trimmed
                .split_once(':')
                .is_some_and(|(_, value)| !value.trim().is_empty())
    })
}

pub fn skip_commit_source(source: Option<&str>) -> bool {
    matches!(
        source
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("merge" | "squash")
    )
}

pub fn skip_commit_msg(repo: &Path) -> bool {
    git_path_exists(repo, "MERGE_HEAD") || git_path_exists(repo, "SQUASH_MSG")
}

pub fn commit_message_has_user_content(message: &str) -> bool {
    let (body, _) = split_commit_comments(message);
    body.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#')
    })
}

fn git_path_exists(repo: &Path, name: &str) -> bool {
    git_stdout(repo, &["rev-parse", "--git-path", name])
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| {
            let path = PathBuf::from(text.trim());
            if path.is_absolute() {
                path
            } else {
                repo.join(path)
            }
        })
        .is_some_and(|path| path.exists())
}

pub fn insert_harness_session_trailer(message: &str, session_id: &str) -> Result<String> {
    let session_id = session_id.trim();
    ensure!(!session_id.is_empty(), "session id is required");
    ensure!(
        !session_id.contains('\n') && !session_id.contains('\r') && session_id.len() <= 256,
        "session id is invalid"
    );
    if has_harness_session_trailer(message) || !commit_message_has_user_content(message) {
        return Ok(message.to_string());
    }
    let (body, comments) = split_commit_comments(message);
    let body = body.trim_end_matches(['\r', '\n']);
    let mut out = String::new();
    if last_paragraph_is_trailers(body) {
        out.push_str(body);
        out.push('\n');
        out.push_str("Harness-Session: ");
        out.push_str(session_id);
        out.push('\n');
    } else {
        out.push_str(body);
        out.push_str("\n\nHarness-Session: ");
        out.push_str(session_id);
        out.push('\n');
    }
    if !comments.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") && !comments.starts_with('\n') {
            out.push('\n');
        }
        out.push_str(comments);
        if message.ends_with('\n') && !out.ends_with('\n') {
            out.push('\n');
        }
    } else if message.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

fn validate_managed_hooks(
    hooks_dir: &Path,
    names: impl Iterator<Item = &'static str>,
) -> Result<()> {
    for name in names {
        let path = hooks_dir.join(name);
        if !path.exists() {
            continue;
        }
        let existing = read_hook_text(&path)?;
        ensure_shell_hook(&path, &existing)?;
    }
    Ok(())
}

fn install_one(hooks_dir: &Path, name: &str, block: &str) -> Result<()> {
    let path = hooks_dir.join(name);
    if !path.exists() {
        write_hook(&path, &format!("#!/bin/sh\n{block}"), true)?;
        return Ok(());
    }
    let existing = read_hook_text(&path)?;
    ensure_shell_hook(&path, &existing)?;
    let updated = upsert_block(&existing, block);
    write_hook(&path, &updated, false)?;
    Ok(())
}

fn uninstall_one(hooks_dir: &Path, name: &str) -> Result<()> {
    let path = hooks_dir.join(name);
    if !path.exists() {
        return Ok(());
    }
    let existing = match read_hook_text(&path) {
        Ok(text) => text,
        Err(_) => return Ok(()),
    };
    if !existing.contains(HOOK_BEGIN) {
        return Ok(());
    }
    let stripped = remove_block(&existing);
    if remaining_is_empty(&stripped) {
        fs::remove_file(&path)
            .with_context(|| format!("cannot remove unused hook {}", path.display()))?;
        return Ok(());
    }
    write_hook(&path, &stripped, false)?;
    Ok(())
}

fn file_status(hooks_dir: &Path, name: &str) -> Result<HookFileStatus> {
    let path = hooks_dir.join(name);
    let mut installed = false;
    let mut user_hook = false;
    if path.exists()
        && let Ok(text) = read_hook_text(&path)
    {
        installed = text.contains(HOOK_BEGIN) && text.contains(HOOK_END);
        user_hook = !remaining_is_empty(&remove_block(&text));
    } else if path.exists() {
        user_hook = true;
    }
    Ok(HookFileStatus {
        name: name.to_string(),
        installed,
        user_hook,
        path: path.display().to_string(),
    })
}

fn managed_block(name: &str, request: &HookInstallRequest) -> String {
    let executable = sh_quote(&request.executable.display().to_string());
    let db = sh_quote(&absolutize_path(&request.db).display().to_string());
    format!(
        "{HOOK_BEGIN}\n# Managed by memora checkpoint hook. Failures never abort git commit.\n(\n  MEMORA_BIN={executable}\n  MEMORA_DB={db}\n  MEMORA_PROJECT=$(git rev-parse --show-toplevel 2>/dev/null || pwd)\n  if [ -x \"$MEMORA_BIN\" ]; then\n    \"$MEMORA_BIN\" --project \"$MEMORA_PROJECT\" --db \"$MEMORA_DB\" checkpoint hook {name} \"$@\"\n  elif command -v memora >/dev/null 2>&1; then\n    memora --project \"$MEMORA_PROJECT\" --db \"$MEMORA_DB\" checkpoint hook {name} \"$@\"\n  fi\n) || true\n{HOOK_END}\n"
    )
}

fn pre_push_block(request: &HookInstallRequest, remote: &str) -> String {
    let executable = sh_quote(&request.executable.display().to_string());
    let db = sh_quote(&absolutize_path(&request.db).display().to_string());
    let remote = sh_quote(remote);
    format!(
        r#"{HOOK_BEGIN}
# Replay the refs to any existing pre-push hook.
if [ "${{1-}}" = {remote} ] && MEMORA_PUSH_INPUT=$(mktemp); then
  if ! cat >"$MEMORA_PUSH_INPUT"; then
    rm -f -- "$MEMORA_PUSH_INPUT"
    echo 'Memora could not preserve Git pre-push input' >&2
    exit 1
  fi
  (
    MEMORA_BIN={executable}
    MEMORA_DB={db}
    MEMORA_PROJECT=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
    if [ -x "$MEMORA_BIN" ]; then
      "$MEMORA_BIN" --project "$MEMORA_PROJECT" --db "$MEMORA_DB" checkpoint hook pre-push -- "$@"
    elif command -v memora >/dev/null 2>&1; then
      memora --project "$MEMORA_PROJECT" --db "$MEMORA_DB" checkpoint hook pre-push -- "$@"
    fi
  ) <"$MEMORA_PUSH_INPUT" || true
  exec <"$MEMORA_PUSH_INPUT"
  rm -f -- "$MEMORA_PUSH_INPUT" || true
  unset MEMORA_PUSH_INPUT
fi
{HOOK_END}
"#
    )
}

pub fn absolutize_path(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    clean_path(&joined)
}

fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn upsert_block(existing: &str, block: &str) -> String {
    if existing.contains(HOOK_BEGIN) {
        return replace_block(existing, block);
    }
    let mut lines = existing.lines();
    let first = lines.next().unwrap_or("");
    if first.starts_with("#!") {
        let rest: Vec<&str> = lines.collect();
        let mut out = String::new();
        out.push_str(first);
        out.push('\n');
        out.push_str(block);
        if !block.ends_with('\n') {
            out.push('\n');
        }
        if !rest.is_empty() {
            out.push_str(&rest.join("\n"));
            if existing.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    } else {
        let mut out = existing.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(block);
        out
    }
}

fn replace_block(existing: &str, block: &str) -> String {
    let Some(start) = existing.find(HOOK_BEGIN) else {
        return upsert_block(existing, block);
    };
    let Some(end_rel) = existing[start..].find(HOOK_END) else {
        return upsert_block(&remove_block(existing), block);
    };
    let end = start + end_rel + HOOK_END.len();
    let mut out = String::new();
    out.push_str(&existing[..start]);
    out.push_str(block.trim_end_matches('\n'));
    let rest = existing[end..].trim_start_matches('\n');
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(rest);
        if existing.ends_with('\n') && !out.ends_with('\n') {
            out.push('\n');
        }
    } else if existing.ends_with('\n') || block.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn remove_block(existing: &str) -> String {
    let Some(start) = existing.find(HOOK_BEGIN) else {
        return existing.to_string();
    };
    let end = existing[start..]
        .find(HOOK_END)
        .map(|rel| start + rel + HOOK_END.len())
        .unwrap_or(existing.len());
    let mut out = String::new();
    out.push_str(existing[..start].trim_end_matches('\n'));
    let rest = existing[end..].trim_start_matches('\n');
    if !out.is_empty() && !rest.is_empty() {
        out.push('\n');
    }
    out.push_str(rest);
    if existing.ends_with('\n') && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn remaining_is_empty(text: &str) -> bool {
    text.lines().all(|line| {
        let trimmed = line.trim();
        trimmed.is_empty() || trimmed == "#!/bin/sh" || trimmed == "#!/bin/bash"
    })
}

fn read_hook_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("cannot read hook {}", path.display()))?;
    if bytes.contains(&0) {
        bail!(
            "refusing to modify binary git hook {}; remove or relocate it first",
            path.display()
        );
    }
    String::from_utf8(bytes).with_context(|| {
        format!(
            "refusing to modify non-text git hook {}; expected a POSIX shell script",
            path.display()
        )
    })
}

fn ensure_shell_hook(path: &Path, text: &str) -> Result<()> {
    let first = text.lines().next().unwrap_or("").trim();
    if let Some(stripped) = first.strip_prefix("#!") {
        let interpreter = stripped.trim().to_ascii_lowercase();
        if is_shell_shebang(&interpreter) {
            return Ok(());
        }
        bail!(
            "refusing to modify non-shell git hook {} ({}); keep the existing interpreter and install a wrapper yourself",
            path.display(),
            first
        );
    }
    if looks_like_foreign_script(text) {
        bail!(
            "refusing to modify non-shell git hook {}; expected a POSIX shell script",
            path.display()
        );
    }
    Ok(())
}

fn is_shell_shebang(interpreter: &str) -> bool {
    let token = interpreter
        .split_whitespace()
        .find(|part| *part != "/usr/bin/env" && *part != "env" && !part.starts_with('-'))
        .unwrap_or(interpreter);
    let name = Path::new(token)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(token);
    matches!(name, "sh" | "bash" | "dash" | "zsh" | "ksh")
}

fn looks_like_foreign_script(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("python")
        || lower.contains("node")
        || lower.contains("ruby")
        || lower.contains("perl")
}

fn write_hook(path: &Path, contents: &str, create_new: bool) -> Result<()> {
    let previous_mode = existing_mode(path);
    let tmp = path.with_extension("memora-tmp");
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .with_context(|| format!("cannot write hook {}", tmp.display()))?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("cannot replace hook {}", path.display()))?;
    if create_new {
        set_mode(path, 0o755)?;
    } else if let Some(mode) = previous_mode {
        set_mode(path, mode)?;
    } else {
        set_mode(path, 0o755)?;
    }
    Ok(())
}

fn existing_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .ok()
            .map(|metadata| metadata.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(mode);
        fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn split_commit_comments(message: &str) -> (&str, &str) {
    let scissors_at = find_scissors(message);
    let region_end = scissors_at.unwrap_or(message.len());
    let mut split_at = region_end;
    let mut cursor = region_end;
    let mut saw_comment = scissors_at.is_some();
    while cursor > 0 {
        let line_start = message[..cursor]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let line = &message[line_start..cursor];
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() || trimmed.starts_with('#') {
            if trimmed.starts_with('#') {
                saw_comment = true;
            }
            split_at = line_start;
            if line_start == 0 {
                break;
            }
            cursor = line_start.saturating_sub(1);
            continue;
        }
        break;
    }
    if saw_comment {
        (&message[..split_at], &message[split_at..])
    } else {
        (message, "")
    }
}

fn find_scissors(message: &str) -> Option<usize> {
    let mut offset = 0;
    for line in message.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']).trim();
        if trimmed.starts_with('#') && trimmed.contains(SCISSORS_MARK) {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

fn last_paragraph_is_trailers(body: &str) -> bool {
    let paragraph = body.rsplit("\n\n").next().unwrap_or(body).trim();
    if paragraph.is_empty() {
        return false;
    }
    paragraph.lines().all(is_trailer_line)
}

fn is_trailer_line(line: &str) -> bool {
    let trimmed = line.trim();
    let Some((key, value)) = trimmed.split_once(':') else {
        return false;
    };
    !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        && !value.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_repo(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "memora@example.com"]);
        git(dir, &["config", "user.name", "Memora"]);
        fs::write(dir.join("work.rs"), "fn work() {}\n").unwrap();
        git(dir, &["add", "work.rs"]);
        git(dir, &["commit", "-q", "-m", "seed"]);
    }

    fn request(dir: &Path) -> HookInstallRequest {
        HookInstallRequest {
            executable: PathBuf::from("/usr/bin/true"),
            project: dir.to_path_buf(),
            db: dir.join("center.sqlite3"),
        }
    }

    #[test]
    fn insert_trailer_before_comments_and_keep_existing_trailers() {
        let message = "Add retry helper\n\nBody text\n\nSigned-off-by: Dev <dev@example.com>\n\n# Please enter the commit message\n# Changes:\n";
        let updated = insert_harness_session_trailer(message, "sess-1").unwrap();
        assert!(
            updated.contains("Signed-off-by: Dev <dev@example.com>\nHarness-Session: sess-1\n")
        );
        let trailer_at = updated.find("Harness-Session: sess-1").unwrap();
        let comment_at = updated.find("# Please enter the commit message").unwrap();
        assert!(trailer_at < comment_at);
        assert_eq!(
            insert_harness_session_trailer(&updated, "sess-2").unwrap(),
            updated
        );
    }

    #[test]
    fn skip_merge_squash_and_existing_trailer_case_insensitive() {
        assert!(skip_commit_source(Some("merge")));
        assert!(skip_commit_source(Some("SQUASH")));
        assert!(!skip_commit_source(Some("message")));
        assert!(has_harness_session_trailer(
            "Ship\n\nharness-session: abc\n"
        ));
    }

    #[test]
    fn install_status_uninstall_preserve_user_shell_hook() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let hooks = resolve_hooks_dir(dir.path())?;
        fs::create_dir_all(&hooks)?;
        let user = "#!/bin/sh\necho user-hook\n";
        fs::write(hooks.join(PREPARE_COMMIT_MSG), user)?;
        set_mode(&hooks.join(PREPARE_COMMIT_MSG), 0o755)?;
        let installed = install_hooks(dir.path(), &request(dir.path()))?;
        assert!(installed.prepare_commit_msg.installed);
        assert!(installed.prepare_commit_msg.user_hook);
        assert!(installed.post_commit.installed);
        assert!(!installed.post_commit.user_hook);
        let prepare = fs::read_to_string(hooks.join(PREPARE_COMMIT_MSG))?;
        assert!(prepare.contains("echo user-hook"));
        assert!(prepare.contains(HOOK_BEGIN));
        let removed = uninstall_hooks(dir.path())?;
        assert!(!removed.prepare_commit_msg.installed);
        assert!(removed.prepare_commit_msg.user_hook);
        assert!(!removed.post_commit.installed);
        let restored = fs::read_to_string(hooks.join(PREPARE_COMMIT_MSG))?;
        assert!(restored.contains("echo user-hook"));
        assert!(!restored.contains(HOOK_BEGIN));
        assert!(!hooks.join(POST_COMMIT).exists());
        Ok(())
    }

    #[test]
    fn refuse_python_and_binary_hooks() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let hooks = resolve_hooks_dir(dir.path())?;
        fs::create_dir_all(&hooks)?;
        fs::write(
            hooks.join(PREPARE_COMMIT_MSG),
            "#!/usr/bin/env python3\nprint('nope')\n",
        )?;
        let err = install_hooks(dir.path(), &request(dir.path())).unwrap_err();
        assert!(err.to_string().contains("non-shell"));
        fs::write(hooks.join(PREPARE_COMMIT_MSG), b"#!/bin/sh\0binary")?;
        let err = install_hooks(dir.path(), &request(dir.path())).unwrap_err();
        assert!(err.to_string().contains("binary"));
        Ok(())
    }

    #[test]
    fn hooks_path_follows_worktree_and_core_hooks_path() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let custom = dir.path().join("custom-hooks");
        git(
            dir.path(),
            &["config", "core.hooksPath", custom.to_str().unwrap()],
        );
        let resolved = resolve_hooks_dir(dir.path())?;
        assert_eq!(resolved, custom);
        git(dir.path(), &["config", "--unset", "core.hooksPath"]);
        let worktree = dir.path().join("wt");
        git(
            dir.path(),
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        );
        let worktree_hooks = resolve_hooks_dir(&worktree)?;
        assert!(
            worktree_hooks.ends_with("hooks") || worktree_hooks.to_string_lossy().contains("hooks")
        );
        install_hooks(&worktree, &request(&worktree))?;
        let status = hook_status(&worktree)?;
        assert!(status.prepare_commit_msg.installed);
        uninstall_hooks(&worktree)?;
        Ok(())
    }

    #[test]
    fn empty_commit_message_is_left_untouched() {
        let message = "\n# Please enter the commit message\n# Changes:\n";
        assert!(!commit_message_has_user_content(message));
        assert_eq!(
            insert_harness_session_trailer(message, "sess-1").unwrap(),
            message
        );
    }

    #[test]
    fn trailer_is_inserted_before_commit_v_scissors_and_diff() {
        let message = "Add retry helper\n\n# Please enter the commit message\n# ------------------------ >8 ------------------------\n# Do not modify or remove the line above.\ndiff --git a/work.rs b/work.rs\n+fn work() {}\n";
        let updated = insert_harness_session_trailer(message, "sess-v").unwrap();
        let trailer_at = updated.find("Harness-Session: sess-v").unwrap();
        let scissors_at = updated.find(">8").unwrap();
        let diff_at = updated.find("diff --git").unwrap();
        assert!(trailer_at < scissors_at);
        assert!(trailer_at < diff_at);
        assert!(updated.contains("diff --git a/work.rs b/work.rs"));
    }

    #[test]
    fn installed_hook_resolves_worktree_and_absolute_db() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let relative_db = PathBuf::from("center.sqlite3");
        let mut req = request(dir.path());
        req.db = relative_db;
        install_hooks(dir.path(), &req)?;
        let hooks = resolve_hooks_dir(dir.path())?;
        let body = fs::read_to_string(hooks.join(COMMIT_MSG))?;
        assert!(body.contains("git rev-parse --show-toplevel"));
        assert!(!body.contains(&format!("--project '{}'", dir.path().display())));
        let absolute_db = absolutize_path(Path::new("center.sqlite3"));
        assert!(absolute_db.is_absolute());
        assert!(body.contains(&absolute_db.display().to_string()));
        uninstall_hooks(dir.path())?;
        Ok(())
    }

    #[test]
    fn refused_hook_does_not_partially_install() -> Result<()> {
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let hooks = resolve_hooks_dir(dir.path())?;
        fs::write(
            hooks.join(POST_COMMIT),
            "#!/usr/bin/env python3\nprint('nope')\n",
        )?;
        let err = install_hooks(dir.path(), &request(dir.path())).unwrap_err();
        assert!(err.to_string().contains("non-shell"));
        assert!(!hooks.join(PREPARE_COMMIT_MSG).exists());
        assert!(!hooks.join(COMMIT_MSG).exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn install_preserves_existing_hook_permissions() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        init_repo(dir.path());
        let hooks = resolve_hooks_dir(dir.path())?;
        let path = hooks.join(PREPARE_COMMIT_MSG);
        fs::write(&path, "#!/bin/sh\necho user-hook\n")?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions)?;
        install_hooks(dir.path(), &request(dir.path()))?;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o700);
        uninstall_hooks(dir.path())?;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o700);
        Ok(())
    }
}
