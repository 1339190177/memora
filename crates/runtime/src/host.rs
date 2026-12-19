//! Thread-safe in-process workbench handle for L3 hosts.
//!
//! Desktop and the Web HTTP adapter share one [`Workbench`] through this type
//! so review, search, indexing, and model workers stay on a single runtime
//! instance. Hosts call [`MemoraService::open_workbench`] instead of opening
//! SQLite or speaking loopback HTTP themselves.

use crate::{Command, MemoraService, Workbench, models};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Cloneable handle around one runtime [`Workbench`].
#[derive(Clone)]
pub struct WorkbenchHandle {
    inner: Arc<Mutex<Workbench>>,
    models: Arc<Mutex<models::Models>>,
}

impl WorkbenchHandle {
    pub fn from_app(app: Workbench) -> Self {
        let models = app.models.clone();
        Self {
            inner: Arc::new(Mutex::new(app)),
            models,
        }
    }

    pub fn open(db: PathBuf, home: PathBuf, project: Option<PathBuf>) -> Result<Self> {
        Ok(Self::from_app(Workbench::open(db, home, project)?))
    }

    pub fn models(&self) -> Arc<Mutex<models::Models>> {
        self.models.clone()
    }

    pub fn dispatch(&self, cmd: Command, scope: Option<i64>, now: i64) -> Result<Value> {
        self.inner.lock().unwrap().dispatch(cmd, scope, now)
    }

    /// Decode a workbench `Command` JSON object and dispatch it in-process.
    pub fn dispatch_json(&self, body: &Value, scope: Option<i64>) -> Result<Value> {
        let cmd: Command = serde_json::from_value(body.clone()).context("Invalid request")?;
        self.dispatch(cmd, scope, unix_now())
    }

    pub fn tick(&self, now: i64) -> Result<()> {
        self.inner.lock().unwrap().tick(now)
    }
}

impl MemoraService {
    /// Open the multi-project workbench used by Desktop and the Web adapter.
    pub fn open_workbench(
        db: impl AsRef<Path>,
        home: impl AsRef<Path>,
        project: Option<PathBuf>,
    ) -> Result<WorkbenchHandle> {
        WorkbenchHandle::open(
            db.as_ref().to_path_buf(),
            home.as_ref().to_path_buf(),
            project,
        )
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workbench_handle_dispatches_projects_in_process() -> Result<()> {
        let home = tempfile::tempdir()?;
        let handle =
            MemoraService::open_workbench(home.path().join("center.sqlite3"), home.path(), None)?;
        let catalog = handle.dispatch_json(&json!({"op": "projects"}), Some(0))?;
        assert!(catalog["projects"].is_array());
        handle.tick(1)?;
        Ok(())
    }
}
