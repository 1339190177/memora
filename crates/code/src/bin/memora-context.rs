//! Private line protocol for the Node SDK. A process owns exactly one worktree,
//! one in-memory code index and one bounded set of verified read handles.
use anyhow::{Context, Result, ensure};
use memora_code::{CodeIndex, GitRepo, NavigationSession, token_count};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    Query {
        query: String,
        #[serde(default)]
        additions: Vec<(String, String)>,
    },
    Read {
        handle: String,
        offset: usize,
        bytes: usize,
    },
    Count {
        text: String,
    },
}

fn dispatch(
    request: Request,
    root: &str,
    db: &memora_storage::Connection,
    nav: &mut NavigationSession,
) -> Result<Value> {
    let index = CodeIndex::new(db, root);
    match request {
        Request::Status => Ok(json!({"protocol":1,"head":GitRepo::open(root)?.head()?})),
        Request::Count { text } => Ok(json!(token_count(&text))),
        Request::Read {
            handle,
            offset,
            bytes,
        } => {
            ensure!(offset.checked_add(bytes).is_some(), "invalid offset");
            Ok(serde_json::to_value(
                nav.read(&index, &handle, offset, bytes)?,
            )?)
        }
        Request::Query { query, additions } => {
            let q = query.trim();
            ensure!(
                !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
                "invalid or sensitive query"
            );
            let (plan, _) = nav.prepare_task(CodeIndex::new(db, root), q, false, |_| None)?;
            // Bound candidate transfer independently from the final joint budget.
            let mut end = plan.lines().min(1024);
            let page = loop {
                let page = plan.page(0..end)?;
                if page.entries.iter().map(|e| e.ranges.len()).sum::<usize>() <= 224
                    && serde_json::to_vec(&page)?.len() <= 262144
                {
                    break page;
                }
                end /= 2;
            };
            let mut hits = Vec::new();
            if !additions.is_empty() {
                for entry in nav.match_additions(&index, plan.head(), &additions)? {
                    hits.push(json!({"path":entry.path, "kind":entry.category(),"addition":true,
                      "span":{"handle":entry.handle,"start":entry.start,"end":entry.end,"text":entry.excerpt}}));
                }
            }
            for entry in page.entries {
                let kind = entry.category();
                for span in entry.ranges {
                    hits.push(json!({"path":entry.path,"kind":kind,"span":span}));
                }
            }
            let result = json!({"head":plan.head(),"hits":hits,"limited":end < plan.lines()});
            plan.issue(nav, 0..end)?;
            Ok(result)
        }
    }
}

fn main() -> Result<()> {
    let path = std::env::current_dir()?.canonicalize()?;
    let root = path.to_str().context("expected UTF-8 worktree path")?;
    let db = memora_storage::open_in_memory()?;
    let mut nav = NavigationSession::default();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let response = match serde_json::from_str(&line)
            .map_err(anyhow::Error::from)
            .and_then(|req| dispatch(req, root, &db, &mut nav))
        {
            Ok(value) => json!({"value":value}),
            Err(e) => json!({"error":e.to_string()}),
        };
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}
