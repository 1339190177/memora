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
