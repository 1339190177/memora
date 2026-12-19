use crate::envelope::{parse_envelope, verify_envelope};
use crate::model::{GIT_REF_PREFIX, HandoffEnvelope};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use std::path::Path;
use std::process::{Command, Stdio};

pub fn git_ref_name(token: &str) -> Result<String> {
    validate::ref_token(token)?;
    Ok(format!("{GIT_REF_PREFIX}{token}"))
}

pub fn write_ref(repo: &Path, token: &str, envelope: &HandoffEnvelope) -> Result<String> {
    verify_envelope(envelope)?;
    let reference = git_ref_name(token)?;
    let json = serde_json::to_vec_pretty(envelope)?;
    let hash = git_stdin(repo, &["hash-object", "-w", "--stdin"], &json)?;
    git_ok(repo, &["update-ref", &reference, hash.trim()])?;
    Ok(reference)
}

pub fn read_ref(repo: &Path, token: &str) -> Result<HandoffEnvelope> {
    let reference = git_ref_name(token)?;
    let bytes = git_stdout(repo, &["cat-file", "-p", &reference])?;
    parse_envelope(&bytes)
}

pub fn push_ref(repo: &Path, remote: &str, token: &str) -> Result<String> {
    validate::text(remote, "git remote", 128, true)?;
    let reference = git_ref_name(token)?;
    git_ok(repo, &["push", remote, &format!("{reference}:{reference}")])?;
    Ok(reference)
}

pub fn fetch_refs(repo: &Path, remote: &str, token: Option<&str>) -> Result<Vec<String>> {
    validate::text(remote, "git remote", 128, true)?;
    if let Some(token) = token {
        let reference = git_ref_name(token)?;
        git_ok(
            repo,
            &["fetch", remote, &format!("+{reference}:{reference}")],
        )?;
        return Ok(vec![token.to_string()]);
    }
    git_ok(
        repo,
        &[
            "fetch",
            remote,
            &format!("+{GIT_REF_PREFIX}*:{GIT_REF_PREFIX}*"),
        ],
    )?;
    list_local_tokens(repo)
}

pub fn list_local_tokens(repo: &Path) -> Result<Vec<String>> {
    let output = git_stdout(
        repo,
        &["for-each-ref", "--format=%(refname)", GIT_REF_PREFIX],
    )?;
    let text = String::from_utf8(output).context("git ref list is not UTF-8")?;
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix(GIT_REF_PREFIX))
        .filter(|token| !token.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

pub fn is_work_tree(repo: &Path) -> bool {
    git_ok(repo, &["rev-parse", "--is-inside-work-tree"]).is_ok()
}

pub fn detect_branch(repo: &Path) -> Result<Option<String>> {
    match git_stdout(repo, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(bytes) => {
            let branch = String::from_utf8(bytes)?.trim().to_string();
            if branch.is_empty() || branch == "HEAD" {
                Ok(None)
            } else {
                Ok(Some(branch))
            }
        }
        Err(_) => Ok(None),
    }
}

pub fn detect_head(repo: &Path) -> Result<Option<String>> {
    match git_stdout(repo, &["rev-parse", "HEAD"]) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes)?.trim().to_string())),
        Err(_) => Ok(None),
    }
}

pub(crate) fn git_ok(repo: &Path, args: &[&str]) -> Result<()> {
    let output = git(repo).args(args).output().context("git command")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub(crate) fn git_stdout(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git(repo).args(args).output().context("git command")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn git_stdin(repo: &Path, args: &[&str], stdin: &[u8]) -> Result<String> {
    let mut child = git(repo)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("git command")?;
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .context("git stdin")?
        .write_all(stdin)?;
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

pub(crate) fn git(repo: &Path) -> Command {
    let mut git = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        git.env_remove(name);
    }
    git.env("GIT_TERMINAL_PROMPT", "0").current_dir(repo).args([
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
    ]);
    git
}

pub(crate) fn commit_exists(repo: &Path, commit: &str) -> bool {
    git_ok(repo, &["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_ok()
}

pub(crate) fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let status = git(repo)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .context("git merge-base")?;
    Ok(status.success())
}

pub(crate) fn dirty_paths(repo: &Path, paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        let output = git_stdout(repo, &["status", "--porcelain", "-uno"])?;
        return Ok(if output.is_empty() {
            Vec::new()
        } else {
            vec!["<working-tree>".into()]
        });
    }
    let mut args = vec!["status", "--porcelain", "-uno", "--"];
    let owned: Vec<&str> = paths.iter().map(String::as_str).collect();
    args.extend(owned);
    let output = git_stdout(repo, &args)?;
    let text = String::from_utf8(output)?;
    Ok(text
        .lines()
        .filter_map(|line| line.get(3..).map(str::trim).filter(|path| !path.is_empty()))
        .map(ToOwned::to_owned)
        .collect())
}
