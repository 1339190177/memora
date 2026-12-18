PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS code_file(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
 UNIQUE(project,path));
CREATE TABLE IF NOT EXISTS code_symbol(
 id INTEGER PRIMARY KEY, file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 name TEXT NOT NULL, qualified TEXT NOT NULL, kind TEXT NOT NULL,
 first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, snippet TEXT NOT NULL,
 calls TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS code_by_file ON code_symbol(file);
CREATE INDEX IF NOT EXISTS code_by_name ON code_symbol(name);
CREATE TABLE IF NOT EXISTS code_chunk(
 id INTEGER PRIMARY KEY, symbol INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, body TEXT NOT NULL, prefix TEXT NOT NULL,
 vector BLOB, model TEXT);
CREATE INDEX IF NOT EXISTS chunks_by_symbol ON code_chunk(symbol,first_line);
CREATE VIRTUAL TABLE IF NOT EXISTS code_passages USING fts5(symbol,path,body, tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS remove_passage AFTER DELETE ON code_chunk BEGIN
 DELETE FROM code_passages WHERE rowid=old.id;
END;
CREATE VIRTUAL TABLE IF NOT EXISTS code_terms USING fts5(symbol,path,body, tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS code_terms_remove AFTER DELETE ON code_symbol BEGIN
 DELETE FROM code_terms WHERE rowid=old.id;
END;
CREATE TABLE IF NOT EXISTS code_call(
 caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 name TEXT NOT NULL, receiver TEXT NOT NULL, line INTEGER NOT NULL,
 target INTEGER REFERENCES code_symbol ON DELETE SET NULL,
 PRIMARY KEY(caller,name,receiver,line));
CREATE INDEX IF NOT EXISTS code_incoming ON code_call(target);
CREATE TABLE IF NOT EXISTS code_import(
 file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 local TEXT NOT NULL, module TEXT NOT NULL, original TEXT NOT NULL, line INTEGER NOT NULL,
 target INTEGER REFERENCES code_file ON DELETE SET NULL,
 PRIMARY KEY(file,local,module,original,line));
CREATE INDEX IF NOT EXISTS imports_by_target ON code_import(target);
CREATE INDEX IF NOT EXISTS imports_by_name ON code_import(local,file);

-- Extractive symbol summaries use the same row ids as whole definitions.
CREATE VIRTUAL TABLE IF NOT EXISTS code_purpose USING fts5(
    name, actions, topics, tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS remove_purpose AFTER DELETE ON code_symbol BEGIN
 DELETE FROM code_purpose WHERE rowid=old.id;
END;
CREATE TABLE IF NOT EXISTS code_module(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL,
 summary TEXT NOT NULL, vector BLOB, model TEXT, UNIQUE(project,path));
