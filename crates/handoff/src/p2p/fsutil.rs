use anyhow::{Context as _, Result, ensure};
use iroh::SecretKey;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::ids::{self, hex_decode, hex_encode};

/// Atomically write `bytes` to `path` with Unix mode `0600`.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    reject_symlink(path)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent directory for {}", path.display()))?;
    }
    let tmp = temp_path(path);
    reject_symlink(&tmp)?;
    {
        let mut file = open_private_create(&tmp)?;
        file.write_all(bytes)
            .with_context(|| format!("write {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", tmp.display()))?;
    }
    set_private_permissions(&tmp)?;
    fs::rename(&tmp, path)
        .with_context(|| format!("rename {} -> {}", tmp.display(), path.display()))?;
    set_private_permissions(path)?;
    Ok(())
}

pub fn read_to_string(path: &Path) -> Result<String> {
    reject_symlink(path)?;
    fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
}

pub fn load_or_create_secret_key(path: &Path) -> Result<SecretKey> {
    if path.exists() {
        load_secret_key(path)
    } else {
        let key = SecretKey::generate();
        store_secret_key(path, &key)?;
        Ok(key)
    }
}

pub fn load_secret_key(path: &Path) -> Result<SecretKey> {
    let raw = read_to_string(path)?;
    let hex = raw.trim();
    let bytes = hex_decode(hex).context("identity file is not valid hex")?;
    ensure!(
        bytes.len() == 32,
        "identity file must contain a 32-byte key"
    );
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(SecretKey::from_bytes(&key))
}

pub fn store_secret_key(path: &Path, key: &SecretKey) -> Result<()> {
    write_private_file(
        path,
        format!("{}\n", hex_encode(&key.to_bytes())).as_bytes(),
    )
}

pub fn default_p2p_dir() -> Result<PathBuf> {
    let home = std::env::home_dir().context("no home directory for P2P identity")?;
    Ok(home.join(".memora").join("p2p"))
}

pub fn default_peer_identity_path() -> Result<PathBuf> {
    Ok(default_p2p_dir()?.join("identity.key"))
}

pub fn default_coordinator_identity_path() -> Result<PathBuf> {
    Ok(default_p2p_dir()?.join("coordinator.key"))
}

pub fn default_session_state_path() -> Result<PathBuf> {
    Ok(default_p2p_dir()?.join("session-state.json"))
}

pub fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            !meta.file_type().is_symlink(),
            "refusing to write through a symlink: {}",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(
        ".{}.{}.{}.tmp",
        ids::unix_now(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(tmp)
}

fn open_private_create(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("create {}", path.display()))
}

fn set_private_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 0600 {}", path.display()))?;
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_write_is_atomic_and_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.key");
        write_private_file(&path, b"hello\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        write_private_file(&path, b"next\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "next\n");
    }

    #[test]
    fn identity_roundtrip_reuses_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.key");
        let first = load_or_create_secret_key(&path).unwrap();
        let second = load_or_create_secret_key(&path).unwrap();
        assert_eq!(first.to_bytes(), second.to_bytes());
    }
}
