//! Optional structured code anchors attached to a memory record.
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeLocus {
    pub path: String,
    #[serde(default)]
    pub stable_id: String,
    #[serde(default)]
    pub symbol_name: String,
    #[serde(default)]
    pub body_hash: String,
    #[serde(default)]
    pub file_digest: String,
    #[serde(default)]
    pub signature: String,
}

impl CodeLocus {
    pub fn validate(&self) -> Result<()> {
        let path = self.path.trim();
        ensure!(!path.is_empty(), "locus path is required");
        ensure!(
            !path.contains('\0') && !path.starts_with('/'),
            "locus path must be project-relative"
        );
        ensure!(
            Path::new(path)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "locus path must not contain parent segments"
        );
        Ok(())
    }
}

pub fn bind(db: &Connection, memory_id: i64, locus: &CodeLocus) -> Result<()> {
    locus.validate()?;
    db.execute(
        "INSERT INTO memory_locus(memory_id,path,stable_id,symbol_name,body_hash,file_digest,signature)
         VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(memory_id,path,stable_id,symbol_name) DO UPDATE SET
           body_hash=excluded.body_hash,
           file_digest=excluded.file_digest,
           signature=excluded.signature",
        params![
            memory_id,
            locus.path.trim(),
            locus.stable_id.trim(),
            locus.symbol_name.trim(),
            locus.body_hash.trim(),
            locus.file_digest.trim(),
            locus.signature.trim()
        ],
    )?;
    Ok(())
}

pub fn list(db: &Connection, memory_id: i64) -> Result<Vec<CodeLocus>> {
    let mut stmt = db.prepare(
        "SELECT path,stable_id,symbol_name,body_hash,file_digest,signature
         FROM memory_locus WHERE memory_id=? ORDER BY path,stable_id,symbol_name",
    )?;
    let rows = stmt.query_map([memory_id], |r| {
        Ok(CodeLocus {
            path: r.get(0)?,
            stable_id: r.get(1)?,
            symbol_name: r.get(2)?,
            body_hash: r.get(3)?,
            file_digest: r.get(4)?,
            signature: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, MemoryStore, Proposal, Review};

    #[test]
    fn closed_negative_round_trip_and_locus_bind() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", dir.path())?;
        let id = store.propose(
            "local",
            Proposal {
                kind: Kind::ClosedNegative,
                content: "Do not retry the rejected lock rewrite".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        store.review(id, Review::Approve, "local", 2)?;
        let memory = store.explain(id, 2)?.memory;
        assert_eq!(memory.kind, Kind::ClosedNegative);
        assert_eq!(
            serde_json::to_value(memory.kind)?,
            serde_json::json!("closed_negative")
        );
        store.bind_locus(
            id,
            &CodeLocus {
                path: "src/lib.rs".into(),
                symbol_name: "retry".into(),
                ..CodeLocus::default()
            },
        )?;
        assert_eq!(store.loci(id)?[0].symbol_name, "retry");
        store.record_vitality(id, "memory.recall", Some("abc"), "secret task text", 3)?;
        let receipts = store.vitality(id)?;
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].task_sha256,
            crate::vitality::task_sha256("secret task text")
        );
        assert!(!crate::vitality::contains_raw_task(
            store.connection(),
            "secret task text"
        )?);
        assert_eq!(crate::vitality::task_sha256("secret task text").len(), 64);
        assert_ne!(
            crate::vitality::task_sha256("secret task text"),
            blake3::hash(b"secret task text").to_hex().to_string()
        );
        assert!(
            store
                .bind_locus(
                    id,
                    &CodeLocus {
                        path: "../escape.rs".into(),
                        ..CodeLocus::default()
                    }
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn closed_negative_infer_beats_constraint() {
        assert_eq!(
            Kind::infer("Do not retry the old mutex"),
            Kind::ClosedNegative
        );
    }
}
