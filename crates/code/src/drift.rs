//! Recall-time comparison of a stored code locus against the working tree
//! and the current project index. Detection never mutates review state.
use crate::CodeIndex;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    Current,
    FileMissing,
    SymbolDeleted,
    SymbolRenamed,
    SymbolMoved,
    SignatureChanged,
    BodyChanged,
}

impl DriftKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::FileMissing => "file_missing",
            Self::SymbolDeleted => "symbol_deleted",
            Self::SymbolRenamed => "symbol_renamed",
            Self::SymbolMoved => "symbol_moved",
            Self::SignatureChanged => "signature_changed",
            Self::BodyChanged => "body_changed",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocusRef {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DriftHint {
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
    pub kind: DriftKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_stable_id: Option<String>,
}

#[derive(Clone, Debug)]
struct LiveSymbol {
    path: String,
    name: String,
    qualified: String,
    stable_id: String,
    signature: String,
    body_hash: String,
}

fn file_digest(src: &str) -> String {
    format!("v7:{}", blake3::hash(src.as_bytes()).to_hex())
}

fn read_worktree(project: &str, path: &str) -> Option<String> {
    let file = Path::new(project).join(path);
    let meta = file.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    String::from_utf8(std::fs::read(file).ok()?).ok()
}

fn table_ready(db: &Connection) -> bool {
    db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_symbol'")
        .and_then(|mut s| s.exists([]))
        .unwrap_or(false)
}

fn load_symbols(db: &Connection, project: &str) -> Result<Vec<LiveSymbol>> {
    if !table_ready(db) {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT f.path,s.name,s.qualified,COALESCE(s.stable_id,''),COALESCE(s.signature,''),COALESCE(s.body_hash,'')
         FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
    )?;
    let rows = stmt.query_map([project], |r| {
        Ok(LiveSymbol {
            path: r.get(0)?,
            name: r.get(1)?,
            qualified: r.get(2)?,
            stable_id: r.get(3)?,
            signature: r.get(4)?,
            body_hash: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn indexed_digest(db: &Connection, project: &str, path: &str) -> Result<Option<String>> {
    if !table_ready(db) {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT digest FROM code_file WHERE project=? AND path=?",
            params![project, path],
            |r| r.get(0),
        )
        .optional()?)
}

fn names_match(symbol: &LiveSymbol, locus: &LocusRef) -> bool {
    if locus.symbol_name.is_empty() {
        return false;
    }
    symbol.name == locus.symbol_name || symbol.qualified == locus.symbol_name
}

fn find_by_stable<'a>(symbols: &'a [LiveSymbol], stable_id: &str) -> Option<&'a LiveSymbol> {
    if stable_id.is_empty() {
        return None;
    }
    symbols.iter().find(|s| s.stable_id == stable_id)
}

/// Compare one stored locus with the live worktree and optional index rows.
pub fn detect(db: &Connection, project: &str, locus: &LocusRef) -> Result<DriftHint> {
    let mut hint = DriftHint {
        path: locus.path.clone(),
        stable_id: locus.stable_id.clone(),
        symbol_name: locus.symbol_name.clone(),
        kind: DriftKind::Current,
        current_path: None,
        current_name: None,
        current_stable_id: None,
    };
    let live_src = read_worktree(project, &locus.path);
    if live_src.is_none() {
        let symbols = load_symbols(db, project)?;
        if let Some(found) = find_moved_or_renamed(&symbols, locus) {
            hint.kind = if found.path != locus.path {
                DriftKind::SymbolMoved
            } else {
                DriftKind::SymbolRenamed
            };
            hint.current_path = Some(found.path.clone());
            hint.current_name = Some(found.qualified.clone());
            hint.current_stable_id = Some(found.stable_id.clone());
            return Ok(hint);
        }
        hint.kind = DriftKind::FileMissing;
        return Ok(hint);
    }
    let live_src = live_src.unwrap();
    let live_digest = file_digest(&live_src);
    let symbols = load_symbols(db, project)?;
    if locus.stable_id.is_empty() && locus.symbol_name.is_empty() {
        if !locus.file_digest.is_empty() && locus.file_digest != live_digest {
            hint.kind = DriftKind::BodyChanged;
        } else if let Some(indexed) = indexed_digest(db, project, &locus.path)?
            && indexed != live_digest
        {
            hint.kind = DriftKind::BodyChanged;
        }
        return Ok(hint);
    }

    if let Some(current) = find_by_stable(&symbols, &locus.stable_id) {
        return Ok(classify_match(hint, locus, current, &live_digest));
    }

    let same_path: Vec<_> = symbols.iter().filter(|s| s.path == locus.path).collect();
    if let Some(renamed) = same_path.iter().find(|s| {
        (!locus.body_hash.is_empty() && s.body_hash == locus.body_hash)
            || (!locus.signature.is_empty()
                && s.signature == locus.signature
                && !names_match(s, locus))
    }) && !locus.symbol_name.is_empty()
        && !names_match(renamed, locus)
    {
        hint.kind = DriftKind::SymbolRenamed;
        hint.current_path = Some(renamed.path.clone());
        hint.current_name = Some(renamed.qualified.clone());
        hint.current_stable_id = Some(renamed.stable_id.clone());
        return Ok(hint);
    }

    if let Some(moved) = symbols.iter().find(|s| {
        s.path != locus.path
            && (names_match(s, locus)
                || (!locus.body_hash.is_empty() && s.body_hash == locus.body_hash))
    }) {
        hint.kind = DriftKind::SymbolMoved;
        hint.current_path = Some(moved.path.clone());
        hint.current_name = Some(moved.qualified.clone());
        hint.current_stable_id = Some(moved.stable_id.clone());
        return Ok(hint);
    }

    if !locus.symbol_name.is_empty() || !locus.stable_id.is_empty() {
        if symbols.is_empty() {
            if !locus.file_digest.is_empty() && locus.file_digest != live_digest {
                hint.kind = DriftKind::BodyChanged;
            }
            return Ok(hint);
        }
        hint.kind = DriftKind::SymbolDeleted;
        return Ok(hint);
    }

    Ok(hint)
}

fn classify_match(
    mut hint: DriftHint,
    locus: &LocusRef,
    current: &LiveSymbol,
    live_digest: &str,
) -> DriftHint {
    hint.current_path = Some(current.path.clone());
    hint.current_name = Some(current.qualified.clone());
    hint.current_stable_id = Some(current.stable_id.clone());
    if current.path != locus.path {
        hint.kind = DriftKind::SymbolMoved;
        return hint;
    }
    if !locus.symbol_name.is_empty() && !names_match(current, locus) {
        hint.kind = DriftKind::SymbolRenamed;
        return hint;
    }
    if !locus.signature.is_empty() && current.signature != locus.signature {
        hint.kind = DriftKind::SignatureChanged;
        return hint;
    }
    if !locus.body_hash.is_empty() && current.body_hash != locus.body_hash {
        hint.kind = DriftKind::BodyChanged;
        return hint;
    }
    if !locus.file_digest.is_empty() && locus.file_digest != live_digest {
        hint.kind = DriftKind::BodyChanged;
        return hint;
    }
    hint.kind = DriftKind::Current;
    hint
}

fn find_moved_or_renamed<'a>(
    symbols: &'a [LiveSymbol],
    locus: &LocusRef,
) -> Option<&'a LiveSymbol> {
    symbols.iter().find(|s| {
        (!locus.body_hash.is_empty() && s.body_hash == locus.body_hash)
            || names_match(s, locus)
            || (!locus.stable_id.is_empty() && s.stable_id == locus.stable_id)
    })
}

impl CodeIndex<'_> {
    /// Detect drift for one locus. Does not refresh or rewrite the index.
    pub fn detect_drift(&self, locus: &LocusRef) -> Result<DriftHint> {
        detect(self.db, self.project, locus)
    }
}
