CREATE TABLE IF NOT EXISTS graph_node(
  project TEXT NOT NULL,
  kind TEXT NOT NULL,
  key TEXT NOT NULL,
  label TEXT NOT NULL DEFAULT '',
  path TEXT NOT NULL DEFAULT '',
  name TEXT NOT NULL DEFAULT '',
  updated_at INTEGER NOT NULL,
  PRIMARY KEY(project, kind, key)
);
CREATE INDEX IF NOT EXISTS graph_node_lookup
  ON graph_node(project, kind, path, name);
CREATE TABLE IF NOT EXISTS graph_edge(
  project TEXT NOT NULL,
  src_kind TEXT NOT NULL,
  src_key TEXT NOT NULL,
  dst_kind TEXT NOT NULL,
  dst_key TEXT NOT NULL,
  kind TEXT NOT NULL,
  provenance TEXT NOT NULL
    CHECK (provenance IN ('exact','extracted','inferred')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY(project, src_kind, src_key, dst_kind, dst_key, kind)
);
CREATE INDEX IF NOT EXISTS graph_edge_src
  ON graph_edge(project, src_kind, src_key, kind);
CREATE INDEX IF NOT EXISTS graph_edge_dst
  ON graph_edge(project, dst_kind, dst_key, kind);
CREATE TABLE IF NOT EXISTS graph_meta(
  project TEXT PRIMARY KEY,
  synced_at INTEGER NOT NULL,
  nodes INTEGER NOT NULL,
  edges INTEGER NOT NULL,
  source_digest TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS graph_git_cochange(
  project TEXT PRIMARY KEY,
  input_key TEXT NOT NULL,
  pairs TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS graph_cross_edge(
  src_project TEXT NOT NULL,
  src_kind TEXT NOT NULL,
  src_key TEXT NOT NULL,
  dst_project TEXT NOT NULL,
  dst_kind TEXT NOT NULL,
  dst_key TEXT NOT NULL,
  kind TEXT NOT NULL,
  provenance TEXT NOT NULL
    CHECK (provenance IN ('exact','extracted','inferred')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY(src_project, src_kind, src_key, dst_project, dst_kind, dst_key, kind)
);
CREATE INDEX IF NOT EXISTS graph_cross_edge_src
  ON graph_cross_edge(src_project, src_kind, src_key, kind);
CREATE INDEX IF NOT EXISTS graph_cross_edge_dst
  ON graph_cross_edge(dst_project, dst_kind, dst_key, kind);

-- Cache syntax only. Bind names against the *current* project on every read.
CREATE TABLE IF NOT EXISTS graph_markdown(
  project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
  parser INTEGER NOT NULL, document TEXT NOT NULL,
  PRIMARY KEY(project,path)
);
-- Cache only grounded claims, not resolved identifiers or review decisions.
-- A changed or hidden Markdown file also retires its inference cache.
CREATE TABLE IF NOT EXISTS graph_model_batch(
  project TEXT NOT NULL, path TEXT NOT NULL, input TEXT NOT NULL, claims TEXT NOT NULL,
  PRIMARY KEY(project,path,input),
  FOREIGN KEY(project,path) REFERENCES graph_markdown(project,path) ON DELETE CASCADE
);
-- Local model suggestions are not memory or approved knowledge. The key
-- includes source versions, model, quote and resolved endpoints.
CREATE TABLE IF NOT EXISTS graph_proposal(
  project TEXT NOT NULL, id TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
  proposal TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending',
  PRIMARY KEY(project,id)
);
CREATE INDEX IF NOT EXISTS graph_proposal_source ON graph_proposal(project,path,digest);

-- An unreviewed proposal needs a live model batch. Refreshing a batch
-- replaces only its bindings. Decisions and their audit trail outlive it.
CREATE TABLE IF NOT EXISTS graph_model_binding(
  project TEXT NOT NULL, path TEXT NOT NULL, input TEXT NOT NULL, id TEXT NOT NULL,
  PRIMARY KEY(project,path,input,id),
  FOREIGN KEY(project,path,input) REFERENCES graph_model_batch(project,path,input) ON DELETE CASCADE,
  FOREIGN KEY(project,id) REFERENCES graph_proposal(project,id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS graph_model_binding_proposal ON graph_model_binding(project,id);
