//! Shared SQLite connection, schema application, common identifiers, and secret filtering.
//! Domain crates own their tables; this crate owns how a database is opened.

mod connection;
mod id;
mod migrate;
mod paths;
mod sensitive;
mod time;

pub use connection::{open, open_in_memory};
pub use id::{ProjectId, RecordId};
pub use migrate::{add_column_if_missing, apply_sql, column_exists};
pub use paths::{cache_dir, data_dir, expand_user_path, project_slug};
pub use rusqlite::{self, Connection};
pub use sensitive::{CREDENTIAL_KEYS, sensitive};
pub use time::{UnixSeconds, unix_now};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_enables_foreign_keys_and_applies_schema() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = open(dir.path().join("center.sqlite3"))?;
        let enabled: i64 = db.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        assert_eq!(enabled, 1);
        apply_sql(
            &db,
            "CREATE TABLE parent(id INTEGER PRIMARY KEY);
             CREATE TABLE child(id INTEGER PRIMARY KEY, parent INTEGER REFERENCES parent);",
        )?;
        assert!(db.execute("INSERT INTO child VALUES(1, 9)", []).is_err());
        db.execute("INSERT INTO parent VALUES(9)", [])?;
        db.execute("INSERT INTO child VALUES(1, 9)", [])?;
        Ok(())
    }

    #[test]
    fn add_column_if_missing_is_idempotent() -> anyhow::Result<()> {
        let db = open_in_memory()?;
        apply_sql(&db, "CREATE TABLE item(id INTEGER PRIMARY KEY);")?;
        assert!(!column_exists(&db, "item", "label")?);
        assert!(add_column_if_missing(&db, "item", "label", "TEXT")?);
        assert!(column_exists(&db, "item", "label")?);
        assert!(!add_column_if_missing(&db, "item", "label", "TEXT")?);
        Ok(())
    }

    #[test]
    fn identifiers_and_clock_are_plain_values() {
        let id = RecordId::from(7);
        assert_eq!(i64::from(id), 7);
        let project = ProjectId::from("/tmp/demo".to_string());
        assert_eq!(project.as_str(), "/tmp/demo");
        assert!(unix_now() > 0);
    }

    #[test]
    fn sensitive_detects_common_secret_markers() {
        assert!(sensitive("Authorization: Bearer abc"));
        assert!(sensitive("api_key=secret"));
        assert!(!sensitive("fn review() {}"));
    }
}
