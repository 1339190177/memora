PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS memory(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, fingerprint TEXT NOT NULL,
 kind TEXT NOT NULL, content TEXT NOT NULL, topic TEXT, state TEXT NOT NULL DEFAULT 'pending',
 observed_at INTEGER NOT NULL, valid_from INTEGER, valid_until INTEGER, replaces INTEGER REFERENCES memory,
 UNIQUE(project,fingerprint));
CREATE INDEX IF NOT EXISTS topic ON memory(project,topic,state);
CREATE TABLE IF NOT EXISTS evidence(
 memory_id INTEGER NOT NULL REFERENCES memory, agent TEXT NOT NULL, path TEXT NOT NULL, position TEXT NOT NULL,
 role TEXT NOT NULL, event_time TEXT, hash TEXT NOT NULL, live INTEGER NOT NULL DEFAULT 1,
 PRIMARY KEY(memory_id,agent,path,position));
CREATE INDEX IF NOT EXISTS by_path ON evidence(path,agent,live);
CREATE TABLE IF NOT EXISTS checkpoint(
 project TEXT NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL,
 digest TEXT NOT NULL, offset INTEGER NOT NULL, workspace TEXT,
 PRIMARY KEY(project,agent,path));
CREATE TABLE IF NOT EXISTS audit(memory_id INTEGER REFERENCES memory, at INTEGER, actor TEXT, action TEXT);
CREATE INDEX IF NOT EXISTS history ON audit(memory_id);
CREATE VIRTUAL TABLE IF NOT EXISTS terms USING fts5(body);
CREATE TABLE IF NOT EXISTS support(
 summary INTEGER REFERENCES memory, observation INTEGER REFERENCES memory,
 PRIMARY KEY(summary, observation));
CREATE VIEW IF NOT EXISTS supported_memory AS
 SELECT m.*,
 (SELECT count(*) FROM evidence e WHERE e.memory_id=m.id AND e.live)
 + (SELECT count(*) FROM support s WHERE s.summary=m.id) AS sources,
 EXISTS (SELECT 1 FROM support s JOIN memory orig ON orig.id=s.observation
         WHERE s.summary=m.id AND (orig.state NOT IN ('active','pending')
           OR NOT EXISTS (SELECT 1 FROM evidence e WHERE e.memory_id=orig.id AND e.live))) AS missing_support
 FROM memory m;
CREATE TABLE IF NOT EXISTS model_cache(
 project TEXT NOT NULL, digest TEXT NOT NULL, response TEXT NOT NULL,
 PRIMARY KEY(project,digest));
CREATE TABLE IF NOT EXISTS brief_item(
 id INTEGER PRIMARY KEY REFERENCES memory, title TEXT NOT NULL, rank INTEGER,
 peer INTEGER REFERENCES memory, reason TEXT);
CREATE TABLE IF NOT EXISTS brief_run(
 project TEXT PRIMARY KEY, model TEXT NOT NULL, at INTEGER NOT NULL, report TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace(
 id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, opened INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS recall_hint(
 memory_id INTEGER PRIMARY KEY REFERENCES memory, aliases TEXT NOT NULL DEFAULT '',
 feedback INTEGER NOT NULL DEFAULT 0 CHECK(feedback BETWEEN -1 AND 1));
CREATE TABLE IF NOT EXISTS personal_pin(memory_id INTEGER PRIMARY KEY REFERENCES memory);
CREATE TABLE IF NOT EXISTS saved_chat(
 id INTEGER PRIMARY KEY, workspace_id INTEGER NOT NULL, agent TEXT NOT NULL,
 at INTEGER NOT NULL, title TEXT NOT NULL, turns TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS embedding(
 memory_id INTEGER PRIMARY KEY REFERENCES memory, model TEXT NOT NULL,
 digest TEXT NOT NULL, vector BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS english_summary(
 memory_id INTEGER PRIMARY KEY REFERENCES memory ON DELETE CASCADE,
 digest TEXT NOT NULL, translation TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS local_models(id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL);
