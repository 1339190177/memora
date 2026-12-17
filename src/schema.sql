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
