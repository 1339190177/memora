PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS knowledge_node(
 id TEXT PRIMARY KEY,
 project TEXT NOT NULL,
 kind TEXT NOT NULL,
 name TEXT NOT NULL,
 summary TEXT NOT NULL,
 aliases TEXT NOT NULL DEFAULT '[]',
 source TEXT NOT NULL,
 evidence TEXT NOT NULL,
 scope TEXT NOT NULL,
 modality TEXT NOT NULL,
 confidence REAL NOT NULL,
 review_state TEXT NOT NULL,
 origin TEXT NOT NULL DEFAULT 'explicit_declaration',
 digest TEXT NOT NULL,
 source_digest TEXT NOT NULL DEFAULT '',
 memory_id INTEGER,
 symbol_id TEXT,
 path TEXT,
 present INTEGER NOT NULL DEFAULT 1,
 updated_at INTEGER NOT NULL,
 UNIQUE(project, kind, name, source));
CREATE INDEX IF NOT EXISTS knowledge_node_scope ON knowledge_node(project, kind, review_state);
CREATE INDEX IF NOT EXISTS knowledge_node_symbol ON knowledge_node(project, symbol_id);
CREATE INDEX IF NOT EXISTS knowledge_node_memory ON knowledge_node(project, memory_id);
CREATE TABLE IF NOT EXISTS knowledge_relation(
 id TEXT PRIMARY KEY,
 project TEXT NOT NULL,
 kind TEXT NOT NULL,
 from_id TEXT NOT NULL REFERENCES knowledge_node(id),
 to_id TEXT NOT NULL REFERENCES knowledge_node(id),
 source TEXT NOT NULL,
 evidence TEXT NOT NULL,
 scope TEXT NOT NULL,
 modality TEXT NOT NULL,
 confidence REAL NOT NULL,
 review_state TEXT NOT NULL,
 origin TEXT NOT NULL DEFAULT 'explicit_declaration',
 digest TEXT NOT NULL,
 source_digest TEXT NOT NULL DEFAULT '',
 present INTEGER NOT NULL DEFAULT 1,
 updated_at INTEGER NOT NULL,
 UNIQUE(project, kind, from_id, to_id, source));
CREATE INDEX IF NOT EXISTS knowledge_rel_from ON knowledge_relation(project, from_id, kind, review_state);
CREATE INDEX IF NOT EXISTS knowledge_rel_to ON knowledge_relation(project, to_id, kind, review_state);
CREATE TABLE IF NOT EXISTS knowledge_review(
 id INTEGER PRIMARY KEY,
 project TEXT NOT NULL,
 target_kind TEXT NOT NULL,
 target_id TEXT NOT NULL,
 action TEXT NOT NULL,
 actor TEXT NOT NULL,
 target_digest TEXT,
 at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS knowledge_review_target ON knowledge_review(project, target_id, at);
CREATE VIRTUAL TABLE IF NOT EXISTS knowledge_terms USING fts5(id UNINDEXED, body);
CREATE TABLE IF NOT EXISTS knowledge_revision(
 project TEXT PRIMARY KEY,
 revision INTEGER NOT NULL,
 built_at INTEGER NOT NULL,
 source_digest TEXT NOT NULL);
-- Untrusted local model proposals. Operation keys include the source version.
CREATE TABLE IF NOT EXISTS knowledge_inference(
 project TEXT NOT NULL, operation_key TEXT NOT NULL, model TEXT NOT NULL,
 candidate TEXT NOT NULL, PRIMARY KEY(project,operation_key,model,candidate));
CREATE TABLE IF NOT EXISTS knowledge_boundary(
 project TEXT NOT NULL, target_id TEXT NOT NULL, proof TEXT NOT NULL,
 PRIMARY KEY(project,target_id));
