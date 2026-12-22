//! Only host-bound aliases participate. Pool independently verified pages,
//! then issue just the handles selected under the shared wire budget.
use super::*;
use crate::code::{GitRepo, NavigationSession, token_count};
use crate::runtime::{TaskContext, TaskRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

impl Server {
    fn workspace_service(&self, name: &str) -> Result<std::sync::MutexGuard<'_, MemoraService>> {
        let service = if name == "default" {
            &self.service
        } else {
            self.workspaces
                .get(name)
                .ok_or_else(|| anyhow::anyhow!("unknown workspace alias"))?
        };
        service
            .lock()
            .map_err(|_| anyhow::anyhow!("store unavailable"))
    }

    pub(super) fn federated_task(&self, p: &TaskQuery, names: &[String]) -> Result<String> {
        ensure!(
            p.workspace.is_none()
                && (1..=8).contains(&names.len())
                && names.iter().collect::<HashSet<_>>().len() == names.len(),
            "expected distinct workspaces without workspace"
        );
        let bytes = p.budget_bytes.unwrap_or(if p.budget_tokens.is_some() {
            65536
        } else {
            8192
        });
        let mut pending = Vec::new();
        let mut pages = Vec::new();
        let mut projects = HashSet::new();
        for name in names {
            let db = self.workspace_service(name)?;
            ensure!(
                projects.insert(db.project().to_owned()),
                "duplicate workspace root"
            );
        }
        for name in names {
            let db = self.workspace_service(name)?;
            let mut nav = NavigationSession::default();
            pages.push(db.task_context_with_tokens(
                TaskRequest {
                    query: &p.query,
                    intent: p.intent.as_deref().unwrap_or("auto"),
                    budget: bytes,
                    sessions: false,
                    semantic: !p.lexical.unwrap_or(false),
                    workspace: name,
                },
                &mut nav,
                now(),
                p.budget_tokens,
            )?);
            pending.push(nav);
        }
        let (text, handles) = merge(&p.query, &mut pages, bytes, p.budget_tokens)?;
        for (page, session) in pages.iter().zip(&pending) {
            let db = self.workspace_service(&page.workspace)?;
            session.verify_task_files(db.project(), &handles)?;
            ensure!(
                GitRepo::open(db.project())?.head()? == page.head,
                "workspace changed during retrieval"
            );
        }
        let mut nav = self
            .navigation
            .lock()
            .map_err(|_| anyhow::anyhow!("navigation unavailable"))?;
        for session in pending {
            nav.adopt_task(session, &handles);
        }
        Ok(text)
    }
}

fn line_count(row: &Value) -> usize {
    row["excerpt"].as_str().map_or(0, |t| t.split('\n').count())
}

fn merge(
    query: &str,
    pages: &mut [TaskContext],
    bytes: usize,
    tokens: Option<usize>,
) -> Result<(String, HashSet<String>)> {
    let mut heads = BTreeMap::new();
    let keys = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| s.len() > 1)
        .take(64)
        .map(str::to_lowercase)
        .collect::<HashSet<_>>();
    let mut pool = Vec::new();
    let mut omitted = 0;
    let mut lines = 0;
    for page in pages.iter_mut() {
        heads.insert(page.workspace.clone(), page.head.clone());
        omitted += page.omitted;
        lines += page.omitted_lines;
        for (i, mut row) in page.evidence.drain(..).enumerate() {
            lines += line_count(&row);
            let text = row
                .get("excerpt")
                .and_then(Value::as_str)
                .map(str::to_lowercase)
                .unwrap_or_else(|| row.to_string().to_lowercase());
            let matches = keys.iter().filter(|k| text.contains(k.as_str())).count();
            let score = 1. / (i + 1) as f64 + matches as f64 / keys.len().max(1) as f64;
            row["workspace"] = json!(page.workspace);
            pool.push((score, row));
        }
    }
    pool.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut represented = HashSet::new();
    let mut ranked = Vec::new();
    let mut rest = Vec::new();
    for (_, row) in pool {
        if represented.insert(row["workspace"].as_str().unwrap().to_owned()) {
            ranked.push(row);
        } else {
            rest.push(row);
        }
    }
    ranked.extend(rest);
    let total = ranked.len();
    let mut out = json!({"untrusted":true,"heads":heads,"intent":pages[0].intent,
        "limit_bytes":bytes,"limit_tokens":tokens,"used_bytes":0,
        "omitted":omitted+total,"omitted_lines":lines,"evidence":[]});
    let mut handles = HashSet::new();
    let encode = |out: &mut Value| -> Result<Option<String>> {
        loop {
            let text = serde_json::to_string(out)?;
            if text.len() > bytes {
                return Ok(None);
            }
            if out["used_bytes"] == text.len() {
                return Ok(tokens
                    .is_none_or(|max| token_count(&text) <= max)
                    .then_some(text));
            }
            out["used_bytes"] = json!(text.len());
        }
    };
    let mut text = encode(&mut out)?.ok_or_else(|| anyhow::anyhow!("metadata exceeds budget"))?;
    for row in ranked {
        let count = out["evidence"].as_array().unwrap().len();
        if count >= 256 {
            break;
        }
        let size = line_count(&row);
        out["omitted_lines"] = json!(lines - size);
        let handle = row["handle"].as_str().map(str::to_owned);
        out["evidence"].as_array_mut().unwrap().push(row);
        out["omitted"] = json!(omitted + total - count - 1);
        if let Some(next) = encode(&mut out)? {
            lines -= size;
            text = next;
            if let Some(h) = handle {
                handles.insert(h);
            }
        } else {
            out["evidence"].as_array_mut().unwrap().pop();
        }
    }
    Ok((text, handles))
}
