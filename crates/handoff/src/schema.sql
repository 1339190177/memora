CREATE TABLE IF NOT EXISTS session_handoff(
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    portable_id TEXT NOT NULL,
    source_session_id TEXT NOT NULL,
    source_agent_id TEXT NOT NULL,
    source_runtime TEXT,
    target_constraints TEXT NOT NULL,
    objective TEXT NOT NULL,
    summary TEXT NOT NULL,
    decisions TEXT NOT NULL,
    pending_steps TEXT NOT NULL,
    blockers TEXT NOT NULL,
    changed_files TEXT NOT NULL,
    artifact_refs TEXT NOT NULL,
    source_sequence INTEGER NOT NULL CHECK(source_sequence >= 0),
    source_checkpoint TEXT,
    git_branch TEXT,
    base_commit TEXT,
    head_commit TEXT,
    content_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK(status IN ('open','accepted','consumed','cancelled','expired')),
    accepted_at INTEGER,
    accepted_by TEXT,
    successor_session_id TEXT,
    idempotency_key TEXT,
    UNIQUE(project, portable_id),
    UNIQUE(project, idempotency_key)
);
CREATE INDEX IF NOT EXISTS session_handoff_project_status
    ON session_handoff(project, status, id DESC);

CREATE TABLE IF NOT EXISTS handoff_work_item (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  title TEXT NOT NULL,
  goal TEXT NOT NULL,
  acceptance_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL CHECK (status IN
    ('open','in_progress','blocked','completed','cancelled')),
  external_ref_json TEXT,
  created_by TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  version INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS handoff_work_item_project
    ON handoff_work_item(project, status, updated_at DESC);

CREATE TABLE IF NOT EXISTS handoff_session_ref (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  provider TEXT NOT NULL,
  native_session_id TEXT,
  imported_session_ref TEXT,
  agent_label TEXT NOT NULL,
  workspace_ref TEXT,
  capture_status TEXT NOT NULL,
  identity_confidence TEXT NOT NULL,
  started_at INTEGER,
  ended_at INTEGER,
  previous_session_ref_id TEXT,
  metadata_json TEXT NOT NULL DEFAULT '{}'
);
CREATE UNIQUE INDEX IF NOT EXISTS handoff_session_native_identity
ON handoff_session_ref(project, provider, native_session_id)
WHERE native_session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS handoff_session_ref_project
    ON handoff_session_ref(project, provider, agent_label);

CREATE TABLE IF NOT EXISTS handoff_work_session (
  work_item_id TEXT NOT NULL REFERENCES handoff_work_item(id),
  session_ref_id TEXT NOT NULL REFERENCES handoff_session_ref(id),
  role TEXT NOT NULL,
  linked_by TEXT NOT NULL,
  linked_at INTEGER NOT NULL,
  source TEXT NOT NULL,
  metadata_json TEXT NOT NULL DEFAULT '{}',
  PRIMARY KEY(work_item_id, session_ref_id, role)
);

CREATE TABLE IF NOT EXISTS handoff (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  work_item_id TEXT NOT NULL REFERENCES handoff_work_item(id),
  from_session_ref_id TEXT REFERENCES handoff_session_ref(id),
  from_agent TEXT NOT NULL,
  target_agent TEXT,
  target_role TEXT,
  target_session_ref_id TEXT REFERENCES handoff_session_ref(id),
  reason TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN
    ('prepared','accepted','completed','rejected','cancelled','expired')),
  context_pack_id TEXT,
  version INTEGER NOT NULL DEFAULT 1,
  idempotency_key TEXT,
  request_digest TEXT,
  accepted_by TEXT,
  created_at INTEGER NOT NULL,
  accepted_at INTEGER,
  completed_at INTEGER,
  expires_at INTEGER,
  lease_owner TEXT,
  lease_until INTEGER,
  heartbeat_at INTEGER,
  result_json TEXT,
  session_handoff_id INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS handoff_idempotency
ON handoff(project, idempotency_key)
WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS handoff_project_status
    ON handoff(project, status, created_at DESC);
CREATE INDEX IF NOT EXISTS handoff_by_work_item
    ON handoff(project, work_item_id, created_at DESC);

CREATE TABLE IF NOT EXISTS handoff_context_pack (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL,
  parent_pack_id TEXT,
  schema_version TEXT NOT NULL,
  revision_json TEXT NOT NULL,
  manifest_json TEXT NOT NULL,
  content_json TEXT NOT NULL,
  digest TEXT NOT NULL,
  byte_limit INTEGER NOT NULL,
  used_bytes INTEGER NOT NULL,
  freshness TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS handoff_context_pack_handoff
    ON handoff_context_pack(project, handoff_id, created_at DESC);

CREATE TABLE IF NOT EXISTS handoff_event (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL,
  sequence INTEGER NOT NULL,
  event_type TEXT NOT NULL,
  actor TEXT NOT NULL,
  occurred_at INTEGER NOT NULL,
  payload_json TEXT NOT NULL DEFAULT '{}',
  payload_digest TEXT NOT NULL,
  UNIQUE(handoff_id, sequence)
);
CREATE INDEX IF NOT EXISTS handoff_event_handoff
    ON handoff_event(project, handoff_id, sequence);

CREATE TABLE IF NOT EXISTS handoff_evidence (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL,
  context_pack_id TEXT,
  role TEXT NOT NULL,
  section TEXT,
  kind TEXT NOT NULL,
  locator_json TEXT NOT NULL,
  source_digest TEXT,
  provenance TEXT NOT NULL,
  freshness TEXT NOT NULL,
  included INTEGER NOT NULL DEFAULT 0,
  omission_reason TEXT
);
CREATE INDEX IF NOT EXISTS handoff_evidence_pack
    ON handoff_evidence(project, context_pack_id, section);

CREATE TRIGGER IF NOT EXISTS handoff_event_no_update
BEFORE UPDATE ON handoff_event
BEGIN
  SELECT RAISE(ABORT, 'handoff_event is append-only');
END;
CREATE TRIGGER IF NOT EXISTS handoff_event_no_delete
BEFORE DELETE ON handoff_event
BEGIN
  SELECT RAISE(ABORT, 'handoff_event is append-only');
END;
CREATE TRIGGER IF NOT EXISTS handoff_context_pack_no_update
BEFORE UPDATE ON handoff_context_pack
BEGIN
  SELECT RAISE(ABORT, 'handoff_context_pack is immutable');
END;
CREATE TRIGGER IF NOT EXISTS handoff_context_pack_no_delete
BEFORE DELETE ON handoff_context_pack
BEGIN
  SELECT RAISE(ABORT, 'handoff_context_pack is immutable');
END;
