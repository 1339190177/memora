use anyhow::{Result, ensure};
use memora_storage::sensitive;
use std::path::{Component, Path};

pub(crate) fn text(value: &str, label: &str, max: usize, required: bool) -> Result<()> {
    if required {
        ensure!(!value.trim().is_empty(), "{label} is required");
    }
    ensure!(value.chars().count() <= max, "{label} is too long");
    ensure!(!value.contains('\0'), "{label} contains NUL");
    ensure!(!sensitive(value), "possible secret in {label}");
    Ok(())
}

pub(crate) fn optional_text(value: Option<&str>, label: &str, max: usize) -> Result<()> {
    if let Some(value) = value {
        text(value, label, max, false)?;
        ensure!(!value.trim().is_empty(), "{label} must not be empty");
    }
    Ok(())
}

pub(crate) fn items(values: &[String], label: &str, max_len: usize) -> Result<()> {
    ensure!(values.len() <= max_len, "too many {label}");
    for item in values {
        ensure!(
            !item.trim().is_empty(),
            "handoff list items must not be empty"
        );
        text(item, label, 2_000, true)?;
    }
    Ok(())
}

pub(crate) fn project_relative_path(path: &str) -> Result<()> {
    text(path, "changed file", 2_000, true)?;
    ensure!(
        !path.contains('\\'),
        "changed files must use project-relative POSIX paths"
    );
    let candidate = Path::new(path);
    ensure!(
        !candidate.is_absolute()
            && candidate
                .components()
                .all(|component| matches!(component, Component::Normal(_) | Component::CurDir)),
        "changed files must be project-relative without traversal"
    );
    ensure!(
        !path.split('/').any(|part| part == ".."),
        "changed files must not contain path traversal"
    );
    Ok(())
}

pub(crate) fn git_object_id(value: Option<&str>, label: &str) -> Result<()> {
    if let Some(value) = value {
        text(value, label, 64, true)?;
        ensure!(
            (7..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "{label} must be a Git object id"
        );
    }
    Ok(())
}

pub(crate) fn portable_id(value: &str) -> Result<()> {
    text(value, "portable id", 80, true)?;
    ensure!(
        value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
        "portable id contains invalid characters"
    );
    Ok(())
}

pub(crate) fn ref_token(value: &str) -> Result<()> {
    portable_id(value)?;
    ensure!(
        !value.contains("..") && !value.starts_with('.') && !value.ends_with('.'),
        "handoff ref token is invalid"
    );
    Ok(())
}
