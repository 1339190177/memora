use anyhow::Result;
use rusqlite::Connection;

/// Apply a schema batch. Callers keep ownership of their SQL files.
pub fn apply_sql(db: &Connection, sql: &str) -> Result<()> {
    db.execute_batch(sql)?;
    Ok(())
}

/// Return whether `table` already has `column`.
pub fn column_exists(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name=?2")?
        .exists([table, column])?)
}

/// Add a column when an older database is missing it.
pub fn add_column_if_missing(
    db: &Connection,
    table: &str,
    column: &str,
    decl: &str,
) -> Result<bool> {
    if column_exists(db, table, column)? {
        return Ok(false);
    }
    db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    Ok(true)
}
