//! Evaluate working-tree applicability separately from review state.
use crate::MemoraService;
use crate::drift::detect_locus;
use anyhow::Result;
use memora_memory::{Applicability, CheckedLocus, MemoryApplicability, State};

pub fn evaluate(service: &MemoraService, id: i64, now: i64) -> Result<MemoryApplicability> {
    let memory = service.store().explain(id, now)?.memory;
    let review_state = review_state_name(memory.state);
    let loci = service.loci(id)?;
    if loci.is_empty() {
        return Ok(MemoryApplicability::unchecked(id, review_state));
    }
    let mut checked = Vec::new();
    let mut unchecked = Vec::new();
    let mut saw_stale = false;
    let mut saw_uncertain = false;
    let mut saw_current = false;
    for locus in loci {
        let hint = detect_locus(service, &locus)?;
        checked.push(CheckedLocus {
            path: hint.path.clone(),
            stable_id: hint.stable_id.clone(),
            symbol_name: hint.symbol_name.clone(),
            kind: hint.kind.clone(),
        });
        match hint.kind.as_str() {
            "current" => saw_current = true,
            "unverifiable" => {
                saw_uncertain = true;
                unchecked.push(format!(
                    "{} could not be verified against the current working tree",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
            other => {
                saw_stale = true;
                unchecked.push(format!(
                    "{} is {other}",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
        }
    }
    let (applicability, reason) = if saw_stale {
        (
            Applicability::Stale,
            "anchored code evidence no longer matches the current working tree".into(),
        )
    } else if saw_uncertain {
        (
            Applicability::Uncertain,
            "one or more code anchors could not be fully checked".into(),
        )
    } else if saw_current {
        (
            Applicability::Current,
            "checked code anchors match the current working tree".into(),
        )
    } else {
        (
            Applicability::Uncertain,
            "code anchors were present but none could be confirmed current".into(),
        )
    };
    Ok(MemoryApplicability {
        id,
        review_state,
        applicability,
        reason,
        checked,
        unchecked,
    })
}

pub fn stale_ids(service: &MemoraService, ids: &[i64], now: i64) -> Result<Vec<i64>> {
    let mut stale = Vec::new();
    for id in ids {
        if evaluate(service, *id, now)?
            .applicability
            .withheld_from_default_recall()
        {
            stale.push(*id);
        }
    }
    Ok(stale)
}

fn review_state_name(state: State) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| format!("{state:?}").to_ascii_lowercase())
}

fn locus_label(path: &str, symbol: &str) -> String {
    if symbol.is_empty() {
        path.to_owned()
    } else {
        format!("{path}#{symbol}")
    }
}
