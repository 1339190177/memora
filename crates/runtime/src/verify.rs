//! Four-state provenance verification and store integrity checks.
use crate::MemoraService;
use crate::drift::detect_locus;
use anyhow::Result;
use memora_memory::{Evidence, State};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyState {
    Verified,
    Stale,
    Orphaned,
    UnverifiableHere,
}

impl VerifyState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Stale => "stale",
            Self::Orphaned => "orphaned",
            Self::UnverifiableHere => "unverifiable_here",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryVerdict {
    pub id: i64,
    pub state: VerifyState,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct IntegrityReport {
    pub memory_count: i64,
    pub evidence_count: i64,
    pub support_count: i64,
    pub dangling_support: i64,
    pub orphan_evidence: i64,
    pub missing_memory_rows: i64,
    pub locus_count: i64,
    pub ok: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifyReport {
    pub verified: usize,
    pub stale: usize,
    pub orphaned: usize,
    pub unverifiable_here: usize,
    pub memories: Vec<MemoryVerdict>,
    pub integrity: IntegrityReport,
}

pub fn verify(service: &MemoraService, actor: &str, now: i64) -> Result<VerifyReport> {
    let integrity = integrity(service)?;
    let mut memories = Vec::new();
    let mut stmt = service
        .connection()
        .prepare("SELECT id FROM memory WHERE project=? ORDER BY id")?;
    let ids = stmt
        .query_map([service.project()], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let verdict = verify_memory(service, id, now)?;
        service.record_audit(
            Some(id),
            actor,
            &format!("verify:{}", verdict.state.as_str()),
            now,
        )?;
        memories.push(verdict);
    }
    service.record_audit(
        None,
        actor,
        &format!(
            "verify:store integrity_ok={} dangling_support={} orphan_evidence={}",
            integrity.ok, integrity.dangling_support, integrity.orphan_evidence
        ),
        now,
    )?;
    let mut report = VerifyReport {
        verified: 0,
        stale: 0,
        orphaned: 0,
        unverifiable_here: 0,
        memories,
        integrity,
    };
    for item in &report.memories {
        match item.state {
            VerifyState::Verified => report.verified += 1,
            VerifyState::Stale => report.stale += 1,
            VerifyState::Orphaned => report.orphaned += 1,
            VerifyState::UnverifiableHere => report.unverifiable_here += 1,
        }
    }
    if !report.integrity.ok && report.orphaned == 0 {
        report.orphaned =
            (report.integrity.orphan_evidence + report.integrity.dangling_support).max(1) as usize;
        report.integrity.notes.push(
            "store integrity found missing or dangling records that would otherwise report 0 orphaned"
                .into(),
        );
    }
    Ok(report)
}

fn verify_memory(service: &MemoraService, id: i64, now: i64) -> Result<MemoryVerdict> {
    let explained = service.explain(id, now)?;
    let mut reasons = Vec::new();
    let live: Vec<&Evidence> = explained.evidence.iter().filter(|e| e.live).collect();
    let support_count = explained.observations.len();
    if live.is_empty() && support_count == 0 {
        reasons.push("no live evidence or support".into());
        return Ok(MemoryVerdict {
            id,
            state: VerifyState::Orphaned,
            reasons,
        });
    }

    let mut saw_local = false;
    let mut stale = false;
    let mut unverifiable = false;
    for evidence in &explained.evidence {
        match check_evidence(service, evidence, &explained.memory.content)? {
            EvidenceCheck::Verified => saw_local = true,
            EvidenceCheck::Stale(reason) => {
                saw_local = true;
                stale = true;
                reasons.push(reason);
            }
            EvidenceCheck::Orphaned(reason) => {
                stale = true;
                reasons.push(reason);
            }
            EvidenceCheck::Unverifiable(reason) => {
                unverifiable = true;
                reasons.push(reason);
            }
        }
    }

    for observation in &explained.observations {
        let exists: bool = service.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM memory WHERE id=?)",
            [observation],
            |r| r.get(0),
        )?;
        if !exists {
            reasons.push(format!("dangling support {observation}"));
            return Ok(MemoryVerdict {
                id,
                state: VerifyState::Orphaned,
                reasons,
            });
        }
        let state = service.explain(*observation, now)?.memory.state;
        if !matches!(state, State::Active | State::Pending) {
            stale = true;
            reasons.push(format!("support {observation} is {state:?}"));
        }
    }

    for locus in service.loci(id)? {
        let hint = detect_locus(service, &locus)?;
        if hint.kind != "current" {
            stale = true;
            reasons.push(format!("locus {} {}", locus.path, hint.kind));
        } else {
            saw_local = true;
        }
    }

    let state = if stale {
        VerifyState::Stale
    } else if saw_local {
        VerifyState::Verified
    } else {
        let _ = unverifiable;
        VerifyState::UnverifiableHere
    };
    Ok(MemoryVerdict { id, state, reasons })
}

enum EvidenceCheck {
    Verified,
    Stale(String),
    Orphaned(String),
    Unverifiable(String),
}

fn check_evidence(
    _service: &MemoraService,
    evidence: &Evidence,
    content: &str,
) -> Result<EvidenceCheck> {
    if evidence.path == "proposal" {
        let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
        if digest == evidence.hash {
            return Ok(EvidenceCheck::Verified);
        }
        return Ok(EvidenceCheck::Stale(
            "proposal content hash does not match stored evidence".into(),
        ));
    }
    let path = Path::new(&evidence.path);
    if !path.exists() {
        if evidence.live {
            return Ok(EvidenceCheck::Orphaned(format!(
                "source {} is missing",
                evidence.path
            )));
        }
        return Ok(EvidenceCheck::Stale(format!(
            "source {} is offline",
            evidence.path
        )));
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return Ok(EvidenceCheck::Unverifiable(format!(
                "source {} is not readable here",
                evidence.path
            )));
        }
    };
    if let Ok(text) = std::str::from_utf8(&bytes) {
        let extracted = blake3::hash(content.as_bytes()).to_hex().to_string();
        if extracted == evidence.hash && text.contains(content) {
            return Ok(EvidenceCheck::Verified);
        }
        if text.contains(content) {
            return Ok(EvidenceCheck::Verified);
        }
        let file_hash = blake3::hash(&bytes).to_hex().to_string();
        if file_hash == evidence.hash {
            return Ok(EvidenceCheck::Verified);
        }
        return Ok(EvidenceCheck::Stale(format!(
            "content hash drifted for {}",
            evidence.path
        )));
    }
    Ok(EvidenceCheck::Unverifiable(format!(
        "source {} is not UTF-8",
        evidence.path
    )))
}

fn integrity(service: &MemoraService) -> Result<IntegrityReport> {
    let db = service.connection();
    let project = service.project();
    let memory_count: i64 = db.query_row(
        "SELECT count(*) FROM memory WHERE project=?",
        [project],
        |r| r.get(0),
    )?;
    let evidence_count: i64 = db.query_row(
        "SELECT count(*) FROM evidence e JOIN memory m ON m.id=e.memory_id WHERE m.project=?",
        [project],
        |r| r.get(0),
    )?;
    let support_count: i64 = db.query_row(
        "SELECT count(*) FROM support s JOIN memory m ON m.id=s.summary WHERE m.project=?",
        [project],
        |r| r.get(0),
    )?;
    let dangling_support: i64 = db.query_row(
        "SELECT count(*) FROM support s
         LEFT JOIN memory a ON a.id=s.summary
         LEFT JOIN memory b ON b.id=s.observation
         WHERE a.id IS NULL OR b.id IS NULL",
        [],
        |r| r.get(0),
    )?;
    let orphan_evidence: i64 = db.query_row(
        "SELECT count(*) FROM evidence e LEFT JOIN memory m ON m.id=e.memory_id WHERE m.id IS NULL",
        [],
        |r| r.get(0),
    )?;
    let missing_memory_rows: i64 = db.query_row(
        "SELECT count(*) FROM evidence e
         JOIN memory m ON m.id=e.memory_id
         WHERE m.project=? AND e.live=1 AND NOT EXISTS(SELECT 1 FROM memory x WHERE x.id=e.memory_id)",
        [project],
        |r| r.get(0),
    )?;
    let locus_count: i64 = db
        .query_row(
            "SELECT count(*) FROM memory_locus l JOIN memory m ON m.id=l.memory_id WHERE m.project=?",
            [project],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let mut notes = Vec::new();
    if dangling_support > 0 {
        notes.push(format!("{dangling_support} dangling support rows"));
    }
    if orphan_evidence > 0 {
        notes.push(format!("{orphan_evidence} orphan evidence rows"));
    }
    if memory_count == 0 && evidence_count > 0 {
        notes.push("evidence exists without project memories".into());
    }
    let ok = dangling_support == 0 && orphan_evidence == 0 && missing_memory_rows == 0;
    Ok(IntegrityReport {
        memory_count,
        evidence_count,
        support_count,
        dangling_support,
        orphan_evidence,
        missing_memory_rows,
        locus_count,
        ok,
        notes,
    })
}
