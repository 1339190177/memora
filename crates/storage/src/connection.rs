use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

/// Open a SQLite database and enable foreign keys for this connection.
pub fn open(path: impl AsRef<Path>) -> Result<Connection> {
    configure(Connection::open(path)?)
}

/// Open a private in-memory database with the same connection defaults.
pub fn open_in_memory() -> Result<Connection> {
    configure(Connection::open_in_memory()?)
}

fn configure(db: Connection) -> Result<Connection> {
    db.pragma_update(None, "foreign_keys", true)?;
    Ok(db)
}
