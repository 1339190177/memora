PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS code_file(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
 UNIQUE(project,path));
CREATE TABLE IF NOT EXISTS code_symbol(
 id INTEGER PRIMARY KEY, file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 name TEXT NOT NULL, qualified TEXT NOT NULL, kind TEXT NOT NULL,
 first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, snippet TEXT NOT NULL,
 calls TEXT NOT NULL, vector BLOB, model TEXT);
CREATE INDEX IF NOT EXISTS code_by_file ON code_symbol(file);
CREATE INDEX IF NOT EXISTS code_by_name ON code_symbol(name);
CREATE VIRTUAL TABLE IF NOT EXISTS code_terms USING fts5(symbol,path,body, tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS code_terms_remove AFTER DELETE ON code_symbol BEGIN
 DELETE FROM code_terms WHERE rowid=old.id;
END;
