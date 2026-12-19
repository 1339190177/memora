CREATE TABLE IF NOT EXISTS domain_ir_evidence(
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    path TEXT NOT NULL,
    line_start INTEGER,
    line_end INTEGER,
    symbol TEXT,
    revision TEXT,
    digest TEXT,
    excerpt TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(project, id)
);

CREATE TABLE IF NOT EXISTS domain_ir_node(
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    label TEXT,
    epistemic TEXT NOT NULL,
    revision TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(project, id)
);
CREATE INDEX IF NOT EXISTS domain_ir_node_kind
    ON domain_ir_node(project, kind, id);

CREATE TABLE IF NOT EXISTS domain_ir_claim(
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    subject TEXT NOT NULL,
    predicate TEXT NOT NULL,
    object TEXT NOT NULL,
    epistemic TEXT NOT NULL,
    confidence REAL,
    revision TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(project, subject, predicate, object),
    FOREIGN KEY(project, subject) REFERENCES domain_ir_node(project, id),
    FOREIGN KEY(project, object) REFERENCES domain_ir_node(project, id)
);
CREATE INDEX IF NOT EXISTS domain_ir_claim_subject
    ON domain_ir_claim(project, subject, predicate);
CREATE TABLE IF NOT EXISTS domain_ir_claim_evidence(
    project TEXT NOT NULL,
    claim_id INTEGER NOT NULL REFERENCES domain_ir_claim(id) ON DELETE CASCADE,
    evidence_id TEXT NOT NULL,
    PRIMARY KEY(project, claim_id, evidence_id),
    FOREIGN KEY(project, evidence_id) REFERENCES domain_ir_evidence(project, id)
);

CREATE TABLE IF NOT EXISTS domain_ir_behavior(
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    operation TEXT,
    subject TEXT,
    from_state TEXT,
    to_state TEXT,
    state_kind TEXT,
    condition TEXT,
    description TEXT,
    epistemic TEXT NOT NULL,
    confidence REAL,
    revision TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(project, id),
    FOREIGN KEY(project, operation) REFERENCES domain_ir_node(project, id),
    FOREIGN KEY(project, subject) REFERENCES domain_ir_node(project, id),
    FOREIGN KEY(project, from_state) REFERENCES domain_ir_node(project, id),
    FOREIGN KEY(project, to_state) REFERENCES domain_ir_node(project, id)
);
CREATE INDEX IF NOT EXISTS domain_ir_behavior_operation
    ON domain_ir_behavior(project, operation, kind);
CREATE TABLE IF NOT EXISTS domain_ir_behavior_link(
    project TEXT NOT NULL,
    behavior_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    target_id TEXT NOT NULL,
    PRIMARY KEY(project, behavior_id, relation, target_id),
    FOREIGN KEY(project, behavior_id) REFERENCES domain_ir_behavior(project, id) ON DELETE CASCADE,
    FOREIGN KEY(project, target_id) REFERENCES domain_ir_node(project, id)
);
CREATE TABLE IF NOT EXISTS domain_ir_behavior_evidence(
    project TEXT NOT NULL,
    behavior_id TEXT NOT NULL,
    evidence_id TEXT NOT NULL,
    PRIMARY KEY(project, behavior_id, evidence_id),
    FOREIGN KEY(project, behavior_id) REFERENCES domain_ir_behavior(project, id) ON DELETE CASCADE,
    FOREIGN KEY(project, evidence_id) REFERENCES domain_ir_evidence(project, id)
);
