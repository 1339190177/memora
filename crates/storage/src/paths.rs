//! Cross-platform locations for Memora data, caches, and user-supplied paths.
use std::path::{Path, PathBuf};

/// Private application data. Unix keeps `~/.local/share/memora` unless
/// `XDG_DATA_HOME` is set. Windows uses `%LOCALAPPDATA%\memora`, and keeps an
/// existing legacy Unix-style directory so older installs stay readable.
pub fn data_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let legacy = home.join(".local").join("share").join("memora");
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
            let current = PathBuf::from(local).join("memora");
            if current.exists() || !legacy.exists() {
                return current;
            }
        }
        legacy
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(xdg).join("memora");
        }
        home.join(".local/share/memora")
    }
}

/// Download and helper caches. Unix keeps `~/.cache/memora` unless
/// `XDG_CACHE_HOME` is set. Windows stores caches under the data directory.
pub fn cache_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        data_dir(home).join("cache")
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
            return PathBuf::from(xdg).join("memora");
        }
        home.join(".cache/memora")
    }
}

/// Expand `~`, `~/...` and `~\...` against the current home directory.
pub fn expand_user_path(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        return home.to_path_buf();
    }
    for prefix in ["~/", "~\\"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

/// Session folder names used by Claude, Cursor and Qoder. Path separators and
/// the Windows drive colon become `-`, matching those tools' project slugs.
pub fn project_slug(project: &str) -> String {
    project
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_home_prefixes_and_keeps_absolute_paths() {
        let home = Path::new("/tmp/memora-home");
        assert_eq!(expand_user_path("~", home), home);
        assert_eq!(expand_user_path("~/Atlas", home), home.join("Atlas"));
        assert_eq!(expand_user_path("~\\Atlas", home), home.join("Atlas"));
        assert_eq!(
            expand_user_path("/tmp/project", home),
            PathBuf::from("/tmp/project")
        );
    }

    #[test]
    fn slugs_replace_separators_and_drive_colons() {
        assert_eq!(project_slug("/Users/dev/Atlas"), "-Users-dev-Atlas");
        assert_eq!(project_slug(r"C:\Users\dev\Atlas"), "C--Users-dev-Atlas");
    }
}
