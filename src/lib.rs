//! Local, project-bound memory. Time is supplied by the caller in Unix seconds.
mod collect;
mod domain;
#[cfg(feature = "local-model")]
pub mod embedding;
#[cfg(feature = "local-model")]
mod models;
#[cfg(feature = "local-model")]
mod rerank;
mod retrieval;
mod store;
pub use collect::{Inventory, Scan, Source};
pub use domain::*;
pub use store::Center;

#[cfg(feature = "web")]
pub mod web;

/// Shared default for CLI and desktop. Keep personal databases out of the checkout.
pub fn default_database(home: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let dir = home.join(".local/share/memora");
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    Ok(dir.join("center.sqlite3"))
}

#[cfg(feature = "local-model")]
pub mod reflection;

#[cfg(feature = "cli")]
pub mod mcp;
