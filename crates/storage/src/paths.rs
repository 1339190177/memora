//! Cross-platform locations for Memora data, caches, and user-supplied paths.
use std::path::{Path, PathBuf};

fn user_home(home: &Path) -> bool {
    std::env::home_dir().as_deref() == Some(home)
}

fn prefer_existing(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if current == legacy || current.exists() || !legacy.exists() {
        current
    } else {
        legacy
    }
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(name).filter(|value| !value.is_empty())?);
    path.is_absolute().then_some(path)
}

/// Private application data. An explicit `--home` stays under that directory.
/// The real Unix profile keeps `~/.local/share/memora` unless `XDG_DATA_HOME`
/// is set and the legacy directory is absent. Windows uses
/// `%LOCALAPPDATA%\memora`, and keeps an existing legacy directory so older
/// installs stay readable.
pub fn data_dir(home: &Path) -> PathBuf {
    let legacy = home.join(".local/share/memora");
    if !user_home(home) {
        return legacy;
    }
    #[cfg(windows)]
    {
        if let Some(local) = absolute_env("LOCALAPPDATA") {
            return prefer_existing(local.join("memora"), legacy);
        }
        legacy
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = absolute_env("XDG_DATA_HOME") {
            return prefer_existing(xdg.join("memora"), legacy);
        }
        legacy
    }
}

/// Download and helper caches. An explicit `--home` stays under that directory.
/// The real Unix profile keeps `~/.cache/memora` unless `XDG_CACHE_HOME` is set
/// and the legacy cache is absent. Windows stores caches under the data
/// directory, and keeps an existing legacy cache so translation installs stay
/// readable.
pub fn cache_dir(home: &Path) -> PathBuf {
    let legacy = home.join(".cache/memora");
    if !user_home(home) {
        return legacy;
    }
    #[cfg(windows)]
    {
        prefer_existing(data_dir(home).join("cache"), legacy)
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = absolute_env("XDG_CACHE_HOME") {
            return prefer_existing(xdg.join("memora"), legacy);
        }
        legacy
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

    #[test]
    fn custom_home_keeps_data_and_cache_under_that_directory() {
        let home = Path::new("/tmp/memora-custom-home");
        assert_ne!(std::env::home_dir().as_deref(), Some(home));
        assert_eq!(data_dir(home), home.join(".local/share/memora"));
        assert_eq!(cache_dir(home), home.join(".cache/memora"));
    }

    #[test]
    fn existing_legacy_directory_wins_over_an_unused_platform_path() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("legacy");
        let current = root.path().join("current");
        std::fs::create_dir(&legacy).unwrap();
        assert_eq!(prefer_existing(current.clone(), legacy.clone()), legacy);
        std::fs::create_dir(&current).unwrap();
        assert_eq!(prefer_existing(current.clone(), legacy), current);
    }
}
