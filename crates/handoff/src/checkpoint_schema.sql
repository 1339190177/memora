CREATE TABLE IF NOT EXISTS work_checkpoint (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  work_item_id TEXT,
  intent TEXT NOT NULL,
  branch TEXT,
  review_status TEXT NOT NULL DEFAULT 'proposed'
    CHECK (review_status IN ('proposed','confirmed','rejected')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  source TEXT NOT NULL DEFAULT 'native'
    CHECK (source IN ('native','correlate','entire_import')),
  external_id TEXT,
  cwd TEXT
);
CREATE INDEX IF NOT EXISTS work_checkpoint_project
  ON work_checkpoint(project, updated_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS work_checkpoint_external
  ON work_checkpoint(project, source, external_id)
  WHERE external_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS work_checkpoint_slice (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  project TEXT NOT NULL,
  session_id TEXT NOT NULL,
  agent TEXT,
  turn_id TEXT,
  turn_index INTEGER,
  prompt_text TEXT,
  started_at INTEGER,
  ended_at INTEGER,
  evidence_path TEXT,
  evidence_position TEXT,
  evidence_hash TEXT,
  cwd TEXT
);
CREATE INDEX IF NOT EXISTS work_checkpoint_slice_checkpoint
  ON work_checkpoint_slice(project, checkpoint_id, turn_index, id);
CREATE INDEX IF NOT EXISTS work_checkpoint_slice_session
  ON work_checkpoint_slice(project, session_id);

CREATE TABLE IF NOT EXISTS work_checkpoint_change (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  project TEXT NOT NULL,
  path TEXT NOT NULL,
  hunk_digest TEXT,
  blob_digest TEXT,
  symbol_name TEXT,
  stable_id TEXT,
  change_kind TEXT
    CHECK (change_kind IS NULL OR change_kind IN (
      'added','removed','renamed','moved','signature_changed','body_changed'))
);
CREATE INDEX IF NOT EXISTS work_checkpoint_change_checkpoint
  ON work_checkpoint_change(project, checkpoint_id, path);
CREATE INDEX IF NOT EXISTS work_checkpoint_change_symbol
  ON work_checkpoint_change(project, symbol_name, stable_id);

CREATE TABLE IF NOT EXISTS work_checkpoint_validation (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  project TEXT NOT NULL,
  kind TEXT NOT NULL
    CHECK (kind IN ('test','build','lint','verify','review')),
  command TEXT,
  check_identity TEXT,
  status TEXT NOT NULL
    CHECK (status IN ('passed','failed','unknown','observed')),
  target_paths TEXT NOT NULL DEFAULT '[]',
  recorded_at INTEGER NOT NULL,
  evidence_ref TEXT
);
CREATE INDEX IF NOT EXISTS work_checkpoint_validation_checkpoint
  ON work_checkpoint_validation(project, checkpoint_id, recorded_at);

CREATE TABLE IF NOT EXISTS work_checkpoint_commit (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  project TEXT NOT NULL,
  commit_sha TEXT NOT NULL,
  repo TEXT,
  confidence TEXT NOT NULL
    CHECK (confidence IN ('explicit','high','medium','low')),
  confidence_reason TEXT,
  trailer_key TEXT,
  review_status TEXT NOT NULL DEFAULT 'proposed'
    CHECK (review_status IN ('proposed','confirmed','rejected')),
  UNIQUE(checkpoint_id, commit_sha)
);
CREATE INDEX IF NOT EXISTS work_checkpoint_commit_sha
  ON work_checkpoint_commit(project, commit_sha);

CREATE TABLE IF NOT EXISTS work_checkpoint_pr (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  project TEXT NOT NULL,
  provider TEXT NOT NULL DEFAULT 'github',
  pr_number INTEGER NOT NULL,
  pr_url TEXT,
  title TEXT,
  state TEXT,
  head_branch TEXT,
  base_branch TEXT,
  head_sha TEXT,
  merge_commit_sha TEXT,
  confidence TEXT NOT NULL DEFAULT 'explicit'
    CHECK (confidence IN ('explicit','high','medium','low')),
  review_status TEXT NOT NULL DEFAULT 'proposed'
    CHECK (review_status IN ('proposed','confirmed','rejected')),
  UNIQUE(checkpoint_id, provider, pr_number)
);
CREATE INDEX IF NOT EXISTS work_checkpoint_pr_number
  ON work_checkpoint_pr(project, pr_number);

CREATE TABLE IF NOT EXISTS work_checkpoint_audit (
  id INTEGER PRIMARY KEY,
  checkpoint_id TEXT NOT NULL,
  project TEXT NOT NULL,
  at INTEGER NOT NULL,
  actor TEXT NOT NULL,
  action TEXT NOT NULL,
  detail TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS work_checkpoint_audit_checkpoint
  ON work_checkpoint_audit(project, checkpoint_id, at, id);

CREATE TABLE IF NOT EXISTS work_checkpoint_publication (
  project TEXT NOT NULL,
  published_id TEXT NOT NULL,
  checkpoint_id TEXT NOT NULL REFERENCES work_checkpoint(id),
  revision TEXT NOT NULL,
  PRIMARY KEY(project, published_id),
  UNIQUE(checkpoint_id)
);
